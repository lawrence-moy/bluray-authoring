//! Barre du haut : menus Fichier, Edition et A propos, choix de l'onglet, nom du projet et jauge du disque.
use crate::i18n::{tr, trf};
use crate::windows_ui::Leave;
use crate::{burn, clean, App, Mode};
use eframe::egui;
use std::path::PathBuf;

impl App {
    /// Barre du haut.
    pub(crate) fn top_bar(&mut self, ctx: &egui::Context, busy: bool) {
        egui::TopBottomPanel::top("barre").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.menu_button(tr("File"), |ui| self.file_menu(ui, busy));
                ui.menu_button(tr("Edit"), |ui| self.edit_menu(ui, busy));
                ui.menu_button(tr("About"), |ui| {
                    if ui.button(tr("Keyboard shortcuts…")).clicked() { self.win.show_shortcuts = true; ui.close_menu(); }
                    if ui.button(tr("About bdauthor…")).clicked() { self.win.show_about = true; ui.close_menu(); }
                });
                ui.separator();
                ui.selectable_value(&mut self.mode, Mode::Projet, tr("Videos"));
                ui.selectable_value(&mut self.mode, Mode::MiseEnPage, tr("Layout"));
                ui.selectable_value(&mut self.mode, Mode::Jaquette, tr("Cover"));
                ui.separator();
                let name = self.path.as_ref().map(|p| clean(p)).unwrap_or_else(|| tr("(project not saved)").into());
                ui.label(format!("{}{}", name, if self.dirty { " *" } else { "" }));
                if let (true, Some(t)) = (self.dirty, self.autosave_ok) {
                    ui.label(egui::RichText::new(trf!("(auto-save {} min ago)", t.elapsed().as_secs() / 60)).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    self.disc_gauge(ui);
                });
            });
            if !self.notice.is_empty() {
                ui.label(egui::RichText::new(&self.notice).weak());
            }
        });
    }

    /// Menu Fichier : projets, gravure, reglages, fermeture.
    fn file_menu(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui.add_enabled_ui(!busy, |ui| {
            if ui.button(tr("New project")).clicked() { ui.close_menu(); self.leave_project(Leave::New); }
            if ui.button(tr("Open project…")).clicked() { ui.close_menu(); self.leave_project(Leave::Open); }
            let mut chosen: Option<PathBuf> = None;
            ui.add_enabled_ui(!self.cfg.recent.is_empty(), |ui| {
                ui.menu_button(tr("Recent projects"), |ui| {
                    for r in self.cfg.recent.clone() {
                        let p = PathBuf::from(&r);
                        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| r.clone());
                        if ui.button(name).on_hover_text(&r).clicked() { chosen = Some(p); ui.close_menu(); }
                    }
                    ui.separator();
                    if ui.button(tr("Clear the list")).clicked() { self.cfg.recent.clear(); self.cfg.save(); ui.close_menu(); }
                });
            });
            if let Some(p) = chosen { ui.close_menu(); self.leave_project(Leave::Recent(p)); }
            if ui.add(egui::Button::new(tr("Save")).shortcut_text("Ctrl+S")).clicked() { ui.close_menu(); self.save(false); }
            if ui.button(tr("Save as…")).clicked() { ui.close_menu(); self.save(true); }
        });
        ui.separator();
        let burn_ok = burn::available();
        let r = ui.add_enabled(burn_ok, egui::Button::new(tr("Burn an ISO image…")));
        let r = if burn_ok { r.on_hover_text(tr("Sends an ISO image to the Windows disc image burner, which asks for the drive and burns the disc.")) } else { r.on_disabled_hover_text(burn::unavailable_reason()) };
        if r.clicked() {
            ui.close_menu();
            let mut dlg = rfd::FileDialog::new().set_title(tr("Burn an ISO image")).add_filter(tr("ISO image"), &["iso"]);
            if let Some(d) = self.build.iso.as_ref().and_then(|p| p.parent()) { dlg = dlg.set_directory(d); }
            if let Some(f) = dlg.pick_file() {
                self.notice = match burn::burn(&f) { Ok(()) => tr("Disc image burner opened: choose the drive and start the burning.").to_string(), Err(e) => trf!("Cannot burn: {}", e) };
            }
        }
        ui.separator();
        if ui.button(tr("Settings…")).clicked() { self.win.show_config = true; ui.close_menu(); }
        ui.separator();
        if ui.button(tr("Quit")).clicked() { ui.close_menu(); ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close); }
    }

    /// Menu Edition : annuler / retablir (mise en page) et fenetres du projet, de generation et de verification.
    fn edit_menu(&mut self, ui: &mut egui::Ui, busy: bool) {
        let edit = !busy && self.mode == Mode::MiseEnPage;
        if ui.add_enabled(edit && self.ed.history.can_undo(), egui::Button::new(tr("Undo")).shortcut_text("Ctrl+Z")).clicked() { self.undo_action(); ui.close_menu(); }
        if ui.add_enabled(edit && self.ed.history.can_redo(), egui::Button::new(tr("Redo")).shortcut_text("Ctrl+Y")).clicked() { self.redo_action(); ui.close_menu(); }
        if self.mode != Mode::MiseEnPage {
            ui.label(egui::RichText::new(tr("Applies to the “Layout” tab")).weak());
        }
        ui.separator();
        if ui.button(tr("Project…")).on_hover_text(tr("Disc and encoding, button style, languages, ISO generation")).clicked() {
            self.win.show_project = true;
            ui.close_menu();
        }
        if ui.button(tr("Build the disc")).on_hover_text(tr("Opens the window that builds the disc and shows its log")).clicked() {
            self.build.open = true;
            ui.close_menu();
        }
        if ui.button(tr("Check the menus…")).on_hover_text(tr("Consistency of pages, buttons, videos and returns: unreachable pages, videos never played, loops, arrows, languages")).clicked() {
            self.win.show_coherence = true;
            ui.close_menu();
        }
    }
}
