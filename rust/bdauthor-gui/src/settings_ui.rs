//! Fenetre des reglages du logiciel (Fichier > Reglages) et mesure des performances d'encodage.
use crate::i18n::{tr, trf};
use crate::{clean, hwenc_ui, os_window, App};
use bdauthor_core::ffmpeg::Tools;
use eframe::egui;
use std::path::{Path, PathBuf};

        /// Tailles proposees pour l'interface.
        const UI_SCALES: [f32; 8] = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

impl App {
    /// Fenetre des reglages.
    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.win.show_config;
        // une fenetre systeme existe tant qu'on l'appelle : seulement quand elle est ouverte
        if open { os_window(ctx, "configuration", tr("Settings"), [640.0, 480.0], &mut open, &mut |ui| self.settings_page(ui)); }
        self.win.show_config = open;
    }

    /// Contenu de la fenetre : onglet choisi, puis enregistrement de ce qui a change.
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let before = self.cfg.clone();
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.win.config_tab, 0, tr("General"));
            ui.selectable_value(&mut self.win.config_tab, 1, tr("Page editor"));
        });
        ui.separator();
        if self.win.config_tab == 1 {
            ui.checkbox(&mut self.cfg.page_veil, tr("Show a veil over the selected widget"));
            crate::help(ui, tr("On: the selected widget is covered with a light veil, in addition to its frame. Off: only the frame is shown, so the widget stays fully visible."));
            if self.cfg != before { self.cfg.save(); }
            return;
        }
        self.look_settings(ui);
        ui.separator();
        self.language_settings(ui);
        ui.separator();
        ui.checkbox(&mut self.cfg.adaptive_preview, tr("Adjust preview refresh while dragging"));
        ui.label(trf!("Last preview render: {} ms", format!("{:.1}", self.ed.render_ms)));
        crate::help(ui, tr("On: the preview is redrawn at the pace your machine can sustain (the frame always follows the mouse without delay). Off: the preview is redrawn on every frame, which is smoother on a fast machine but may slow down on a busy page."));
        ui.separator();
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.autosave, tr("Automatic project backup every"));
            ui.add_enabled(self.cfg.autosave, egui::DragValue::new(&mut self.cfg.autosave_min).range(1..=60).suffix(" min"));
        });
        crate::help(ui, tr("Written to a file next to the project (name.autosave.json), only if the project has changed; the project itself is only modified by “Save”. Offered for restoration after an unexpected stop."));
        ui.separator();
        ui.checkbox(&mut self.cfg.log_ffmpeg, tr("Show the full ffmpeg commands in the build log"));
        crate::help(ui, tr("Each time the disc build starts ffmpeg (encodings, extracted frames, subtitle conversions), its complete command line is written in the log, after a » sign, ready to be copied and run in a console."));
        ui.separator();
        ui.label(egui::RichText::new(tr("Hardware acceleration")).strong());
        hwenc_ui::section(ui, &mut self.cfg.video_encoder, &mut self.cfg.hw_detection);
        ui.separator();
        self.ffmpeg_settings(ui);
        ui.separator();
        self.font_settings(ui);
        ui.separator();
        self.cache_settings(ui);
        ui.separator();
        if ui.checkbox(&mut self.model.cache, tr("Reuse already-encoded videos (cache)")).changed() { self.dirty = true; }
        ui.label(egui::RichText::new(tr("Setting saved with the project.")).weak());
        if self.cfg.lang != before.lang {
            crate::i18n::set_language(&self.cfg.lang);
            // les menus et listes deroulantes gardent la taille de leur premiere ouverture : oubliee pour s'adapter aux nouveaux textes
            ui.ctx().memory_mut(|m| m.reset_areas());
        }
        if self.cfg != before { Tools::set_custom_path(&self.cfg.ffmpeg_path); self.cfg.save(); }
    }

    /// Theme et taille de l'interface.
    fn look_settings(&mut self, ui: &mut egui::Ui) {
        // apparence : theme et taille (appliques des le choix)
        ui.horizontal(|ui| {
            ui.label(tr("Theme:"));
            for (v, l) in [("system", tr("same as the system")), ("dark", tr("dark")), ("light", tr("light"))] {
                if ui.radio(self.cfg.theme == v, l).clicked() { self.cfg.theme = v.to_string(); }
            }
        });
        ui.horizontal(|ui| {
            ui.label(tr("Interface size:"));
            let pct = |z: f32| format!("{:.0} %", z * 100.0);
            egui::ComboBox::from_id_salt("taille_interface").selected_text(pct(self.cfg.ui_scale)).show_ui(ui, |ui| {
                for z in UI_SCALES {
                    if ui.selectable_label((self.cfg.ui_scale - z).abs() < 0.001, pct(z)).clicked() { self.cfg.ui_scale = z; }
                }
            });
            if (self.cfg.ui_scale - 1.0).abs() > 0.001 && ui.small_button(tr("100 %")).clicked() { self.cfg.ui_scale = 1.0; }
        });
        crate::help(ui, tr("Also with Ctrl + and Ctrl − (Ctrl 0: 100 %)."));
    }

    /// Langue de l'interface et modele de traduction.
    fn language_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Langue / Language :");
            let langs = crate::i18n::available();
            let name = |code: &str| langs.iter().find(|(c, _)| c == code).map_or_else(|| code.to_string(), |(_, n)| n.clone());
            let auto = trf!("same as the system ({})", name(&crate::i18n::system_language(&langs)));
            let cur = if self.cfg.lang == crate::i18n::AUTO { auto.clone() } else { name(&self.cfg.lang) };
            egui::ComboBox::from_id_salt("interface_language").selected_text(cur).show_ui(ui, |ui| {
                if ui.selectable_label(self.cfg.lang == crate::i18n::AUTO, auto).clicked() { self.cfg.lang = crate::i18n::AUTO.into(); }
                for (c, n) in &langs {
                    if ui.selectable_label(self.cfg.lang == *c, n).clicked() { self.cfg.lang = c.clone(); }
                }
            });
            if ui.button(tr("Create a translation…")).on_hover_text(tr("Saves a file with all the texts of the interface, to translate into another language. Put the translated file in the “langues” folder next to the program: the language then appears in this list.")).clicked() {
                let mut dlg = rfd::FileDialog::new().add_filter("JSON", &["json"]).set_file_name("langue.json");
                if let Some(d) = crate::i18n::user_dir() { let _ = std::fs::create_dir_all(&d); dlg = dlg.set_directory(d); }
                if let Some(f) = dlg.save_file() {
                    let name = f.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let _ = std::fs::write(f, crate::i18n::template(&name));
                }
            }
        });
    }

    /// Emplacement de ffmpeg.
    fn ffmpeg_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(tr("ffmpeg path (folder containing ffmpeg and ffprobe, or ffmpeg itself):"));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.cfg.ffmpeg_path).hint_text(tr("(automatic: next to the program, then PATH)")).desired_width(320.0));
            if ui.button(tr("Folder…")).clicked() {
                if let Some(d) = rfd::FileDialog::new().set_title(tr("ffmpeg folder")).pick_folder() { self.cfg.ffmpeg_path = clean(&d); }
            }
            if ui.button(tr("File…")).clicked() {
                if let Some(f) = rfd::FileDialog::new().set_title("ffmpeg").pick_file() { self.cfg.ffmpeg_path = clean(&f); }
            }
            if !self.cfg.ffmpeg_path.is_empty() && ui.button(tr("Auto")).clicked() { self.cfg.ffmpeg_path.clear(); }
        });
        // la detection lance ffmpeg : refaite seulement quand le chemin change (resultat gardé en memoire d'interface)
        let key = egui::Id::new("ffmpeg_status");
        let cached: Option<(String, Option<String>)> = ui.data(|d| d.get_temp(key));
        let found = match cached {
            Some((p, r)) if p == self.cfg.ffmpeg_path => r,
            _ => {
                Tools::set_custom_path(&self.cfg.ffmpeg_path);
                let r = Tools::locate().ok().map(|t| t.ffmpeg.display().to_string());
                ui.data_mut(|d| d.insert_temp(key, (self.cfg.ffmpeg_path.clone(), r.clone())));
                r
            }
        };
        match found {
            Some(p) => { ui.label(egui::RichText::new(trf!("Used: {}", p)).weak()); }
            None => { ui.colored_label(egui::Color32::from_rgb(220, 90, 90), tr("ffmpeg/ffprobe not found with this setting.")); }
        }
    }

    /// Dossier de polices supplementaires.
    fn font_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(tr("Additional fonts folder:"));
            crate::help(ui, tr("Fonts of this folder (and of its sub-folders, one level) are added to the font lists of the text widgets, subtitles and cover. Supported formats: TrueType (.ttf) and OpenType (.otf). Not supported: font collections (.ttc, .otc), web fonts (.woff, .woff2) and old PostScript fonts (.pfb). In a project, a font is saved by its file name: on another computer, put the same fonts in its additional fonts folder."));
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.cfg.fonts_dir).hint_text(tr("(none)")).desired_width(320.0));
            if ui.button(tr("Folder…")).clicked() {
                if let Some(d) = rfd::FileDialog::new().set_title(tr("Additional fonts folder")).pick_folder() { self.cfg.fonts_dir = clean(&d); }
            }
            if !self.cfg.fonts_dir.is_empty() && ui.button(tr("None")).clicked() { self.cfg.fonts_dir.clear(); }
        });
        bdauthor_render::set_extra_font_dir(&self.cfg.fonts_dir);
        if !self.cfg.fonts_dir.trim().is_empty() {
            let dir = std::path::Path::new(self.cfg.fonts_dir.trim());
            if dir.is_dir() {
                ui.label(egui::RichText::new(trf!("{} font(s) found", bdauthor_render::extra_fonts().len())).weak());
            } else {
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), tr("Folder not found."));
            }
        }
    }

    /// Dossier du cache de vignettes.
    fn cache_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(tr("Thumbnail cache folder (timelines of the video windows):"));
        ui.horizontal(|ui| {
            let def = bdauthor_core::framesrc::default_strip_cache_dir().map(|d| d.display().to_string()).unwrap_or_default();
            ui.add(egui::TextEdit::singleline(&mut self.cfg.cache_dir).hint_text(trf!("(default: {})", def)).desired_width(320.0));
            if ui.button(tr("Folder…")).clicked() {
                if let Some(d) = rfd::FileDialog::new().set_title(tr("Thumbnail cache folder")).pick_folder() { self.cfg.cache_dir = clean(&d); }
            }
            if !self.cfg.cache_dir.is_empty() && ui.button(tr("Default")).clicked() { self.cfg.cache_dir.clear(); }
        });
        bdauthor_core::framesrc::set_strip_cache_dir(&self.cfg.cache_dir);
        ui.horizontal(|ui| {
            let (n, bytes) = bdauthor_core::framesrc::strip_cache_usage();
            ui.label(egui::RichText::new(trf!("{} strip(s), {} MB (300 MB at most: the oldest are deleted)", n, format!("{:.1}", bytes as f64 / 1048576.0))).weak());
            if ui.add_enabled(n > 0, egui::Button::new(tr("Clear the cache"))).clicked() { bdauthor_core::framesrc::clear_strip_cache(); }
            if let Some(d) = bdauthor_core::framesrc::strip_cache_dir() {
                if ui.button(tr("Open the folder")).clicked() {
                    let _ = std::fs::create_dir_all(&d);
                    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
                    let _ = std::process::Command::new(opener).arg(&d).spawn();
                }
            }
        });
        crate::help(ui, tr("The thumbnails of a video's timeline are kept there once computed: the editors then show them at once. Deleting them is harmless (they are computed again)."));
    }

    /// Mesure des performances (ouverte depuis les reglages) : videos du projet proposees.
    pub(crate) fn bench_window(&mut self, ctx: &egui::Context) {
        let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
        let videos: Vec<PathBuf> = self.model.videos.iter()
            .map(|v| if Path::new(&v.file).is_absolute() { PathBuf::from(&v.file) } else { base.join(&v.file) })
            .filter(|f| f.is_file()).collect();
        hwenc_ui::bench_window(ctx, &self.cfg.video_encoder, &self.cfg.hw_detection, &videos, &self.model.preset, self.model.crf);
    }
}
