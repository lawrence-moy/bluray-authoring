//! Petites fenetres de l'application : fermeture, a propos, recuperation, et ouverture des fenetres de travail (sous-titres, audio,
//! chapitres, image de la video), dont le contenu est dans leur propre module.
use crate::i18n::{tr, trf};
use crate::{age_text, chapters_ui, clean, frame_ui, subs_ui, App, Config};
use eframe::egui;
use std::path::Path;
use std::sync::atomic::Ordering;

impl App {
    /// Fenetre « Quitter bdauthor ? » : projet non enregistre ou construction en cours.
    pub(crate) fn quit_window(&mut self, ctx: &egui::Context, busy: bool) {
        let mut choice: Option<u8> = None;
        egui::Window::new(tr("Quit bdauthor?")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(ctx, |ui| {
            if self.dirty { ui.label(tr("The project has unsaved changes.")); }
            if busy { ui.label(tr("A disc build is in progress: it will be stopped.")); }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if self.dirty && ui.button(tr("Save and quit")).clicked() { choice = Some(2); }
                if ui.button(tr("Quit without saving")).clicked() { choice = Some(1); }
                if ui.button(tr("Cancel")).clicked() { choice = Some(0); }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { choice = Some(0); }
        match choice {
            Some(2) => { if self.save(false) { self.quit_ok = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); } self.confirm_quit = false; }
            Some(1) => { self.cancel.store(true, Ordering::Relaxed); self.quit_ok = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); self.confirm_quit = false; }
            Some(_) => self.confirm_quit = false,
            None => {}
        }
    }

    /// Fenetre « A propos ».
    pub(crate) fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new(tr("About bdauthor")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(ctx, |ui| {
            ui.heading("bdauthor");
            ui.label(trf!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.add_space(4.0);
            ui.label(tr("Blu-ray disc authoring: videos, chapters, interactive menus (HDMV), subtitles, audio tracks, cover and ISO image."));
            ui.add_space(4.0);
            ui.label(egui::RichText::new(tr("Uses ffmpeg (LGPL / GPL, run as a separate program), egui / eframe, rfd, image, ab_glyph and resvg (MIT / Apache-2.0 licenses).")).weak());
            ui.add_space(4.0);
            if let Some(p) = Config::path() { ui.label(egui::RichText::new(trf!("Settings: {}", p.display())).small().weak()); }
            if let Some(d) = crate::i18n::user_dir() { ui.label(egui::RichText::new(trf!("Additional languages: {}", d.display())).small().weak()); }
            ui.add_space(6.0);
            if ui.button(tr("Close")).clicked() { self.show_about = false; }
        });
        if !open { self.show_about = false; }
    }

    /// Propose de restaurer une sauvegarde automatique plus recente que le projet.
    pub(crate) fn recovery_window(&mut self, ctx: &egui::Context) {
        if let Some(a) = self.restore_offer.clone() {
            let when = std::fs::metadata(&a).and_then(|m| m.modified()).map(age_text).unwrap_or_default();
            let mut done = false;
            egui::Window::new(tr("Project recovery")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(trf!("An auto-save more recent than the project was found ({}). The program may have stopped before saving.", when));
                ui.label(egui::RichText::new(clean(&a)).weak());
                ui.horizontal(|ui| {
                    if ui.button(tr("Restore")).clicked() { self.restore_autosave(&a); done = true; }
                    if ui.button(tr("Ignore")).on_hover_text(tr("Keeps the backup file; it will be offered again at next opening")).clicked() { done = true; }
                    if ui.button(tr("Delete the backup")).clicked() { let _ = std::fs::remove_file(&a); done = true; }
                });
            });
            if done { self.restore_offer = None; }
        }
    }

    /// Fenetres de travail ouvertes depuis les panneaux : apercus de sous-titres et audio, chapitres, choix d'une image.
    pub(crate) fn tool_windows(&mut self, ctx: &egui::Context) {
        if let (Some(pv), Ok(r)) = (self.sub_preview.as_mut(), &self.renderer) {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            let (ch, keep) = match self.model.videos.get_mut(pv.video) {
                Some(v) => subs_ui::preview_window(ctx, pv, v, r, &base),
                None => (false, false),
            };
            if ch { self.dirty = true; }
            if !keep { self.sub_preview = None; }
        }
        if let Some(pv) = self.audio_preview.as_mut() {
            if !pv.window(ctx) { self.audio_preview = None; }
        }
        if let Some(vi) = self.chapter_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.chapter_editor = chapters_ui::ChapterEditor::new(&self.model, vi, &base);
        }
        let res = self.chapter_editor.as_mut().map(|ed| chapters_ui::window(ctx, ed, &mut self.model));
        if let Some((ch, keep)) = res {
            if ch { self.dirty = true; self.bump(); }
            if !keep { self.chapter_editor = None; }
        }
        if let Some((page, item, menu)) = self.frame_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.frame_picker = frame_ui::FramePicker::new(&self.model, page, item, menu, &base);
        }
        if let Some((sheet, item)) = self.cover_frame_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.frame_picker = frame_ui::FramePicker::new_cover(&self.model, sheet, item, &base);
        }
        if let Some(vi) = self.thumb_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.frame_picker = frame_ui::FramePicker::new_thumb(&self.model, vi, &base);
        }
        let on_cover = self.frame_picker.as_ref().is_some_and(|fp| fp.is_cover());
        let res = self.frame_picker.as_mut().map(|fp| frame_ui::window(ctx, fp, &mut self.model));
        if let Some((ch, keep)) = res {
            if ch { self.dirty = true; self.bump(); if on_cover { self.cover_gen += 1; } }
            if !keep { self.frame_picker = None; }
        }
    }
}
