//! Petites fenetres de l'application : fermeture, a propos, recuperation, et ouverture des fenetres de travail (sous-titres, audio,
//! chapitres, image de la video), dont le contenu est dans leur propre module.
use crate::i18n::{tr, trf};
use crate::{age_text, audio_ui, chapters_ui, clean, frame_ui, subs_ui, App, Config};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Ce que l'utilisateur a demande et qui remplace le projet ouvert.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Leave { New, Open, Recent(PathBuf) }

/// Fenetres ouvertes, et demandes en attente de leur ouverture.
pub(crate) struct Windows {
    pub(crate) show_config: bool,
    /// onglet des reglages (0 : general, 1 : editeur de page)
    pub(crate) config_tab: u8,
    /// fenetre « Projet » (onglets General, Style des boutons, Langues)
    pub(crate) show_project: bool,
    /// onglet affiche de la fenetre Projet : 0 General, 1 Style des boutons, 2 Langues
    pub(crate) project_tab: u8,
    pub(crate) show_about: bool,
    pub(crate) show_shortcuts: bool,
    /// fenetre « Verifier les menus » : ouverte, filtre de gravite, constat choisi
    pub(crate) show_coherence: bool,
    pub(crate) coherence_filter: Option<bdauthor_core::coherence::Severity>,
    pub(crate) coherence_sel: Option<usize>,
    /// video dont le retrait attend la confirmation de l'utilisateur
    pub(crate) confirm_remove: Option<usize>,
    /// fenetre « Quitter sans enregistrer ? » ; `quit_ok` : la fermeture est confirmee
    pub(crate) confirm_quit: bool,
    pub(crate) quit_ok: bool,
    /// projet a quitter pour un autre, en attente de la reponse sur les modifications non enregistrees
    pub(crate) confirm_leave: Option<Leave>,
    /// fenetre d'apercu du rendu d'une piste de sous-titres
    pub(crate) sub_preview: Option<subs_ui::SubPreview>,
    /// fenetre d'ecoute d'une piste audio
    pub(crate) audio_preview: Option<audio_ui::AudioPreview>,
    /// editeur de chapitres ouvert (une video a la fois) et demande d'ouverture (rang de la video)
    pub(crate) chapter_editor: Option<chapters_ui::ChapterEditor>,
    pub(crate) chapter_request: Option<usize>,
    /// selecteur d'image d'un widget « Image de la video » : (page, element)
    pub(crate) frame_picker: Option<frame_ui::FramePicker>,
    pub(crate) frame_request: Option<(usize, usize, bdauthor_core::editor::MenuId)>,
    /// video dont on choisit la vignette alternative (meme fenetre que le selecteur d'image)
    pub(crate) thumb_request: Option<usize>,
}

impl Default for Windows {
    fn default() -> Self {
        Windows {
            show_config: false,
            config_tab: 0,
            show_project: false,
            project_tab: 0,
            show_about: false,
            show_shortcuts: false,
            show_coherence: false,
            coherence_filter: None,
            coherence_sel: None,
            confirm_remove: None,
            confirm_quit: false,
            quit_ok: false,
            confirm_leave: None,
            sub_preview: None,
            audio_preview: None,
            chapter_editor: None,
            chapter_request: None,
            frame_picker: None,
            frame_request: None,
            thumb_request: None,
        }
    }
}

impl Windows {
    /// Ferme les fenetres de travail : elles portent sur le projet que l'on quitte.
    pub(crate) fn close_tools(&mut self) {
        (self.sub_preview, self.audio_preview, self.chapter_editor, self.frame_picker) = (None, None, None, None);
        (self.chapter_request, self.frame_request, self.thumb_request, self.confirm_remove) = (None, None, None, None);
    }

    /// Les videos ont change de rang (`rank` : nouveau rang, `None` si la video est retiree) : chaque fenetre suit la sienne, ou se
    /// ferme avec elle.
    pub(crate) fn follow_videos(&mut self, rank: impl Fn(usize) -> Option<usize>) {
        fn follow<T>(w: &mut Option<T>, rank: impl Fn(usize) -> Option<usize>, video: impl Fn(&mut T) -> &mut usize) {
            if let Some(x) = w {
                let v = video(x);
                match rank(*v) { Some(n) => *v = n, None => *w = None }
            }
        }
        follow(&mut self.sub_preview, &rank, |p| &mut p.video);
        follow(&mut self.audio_preview, &rank, |p| &mut p.video);
        follow(&mut self.chapter_editor, &rank, |e| &mut e.video);
        follow(&mut self.frame_picker, &rank, |p| &mut p.video);
        self.confirm_remove = None;
    }

    /// Les chemins du projet ont ete reecrits (enregistre dans un autre dossier) : les fenetres reconnaissent toujours leur video.
    pub(crate) fn rename_videos(&mut self, m: &bdauthor_core::model::ProjectModel) {
        let file = |v: usize| m.videos.get(v).map(|v| v.file.clone());
        if let Some(e) = &mut self.chapter_editor { if let Some(f) = file(e.video) { e.vfile = f; } }
        if let Some(p) = &mut self.frame_picker { if let Some(f) = file(p.video) { p.vfile = f; } }
    }
}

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
            Some(2) => { if self.save(false) { self.win.quit_ok = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); } self.win.confirm_quit = false; }
            Some(1) => { self.build.cancel.store(true, Ordering::Relaxed); self.win.quit_ok = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); self.win.confirm_quit = false; }
            Some(_) => self.win.confirm_quit = false,
            None => {}
        }
    }

    /// Quitte le projet ouvert pour un autre ; s'il n'est pas enregistre, la question est d'abord posee.
    pub(crate) fn leave_project(&mut self, to: Leave) {
        if self.dirty { self.win.confirm_leave = Some(to); return; }
        self.go_to(to);
    }

    fn go_to(&mut self, to: Leave) {
        match to {
            Leave::New => self.new_project(),
            Leave::Open => self.open(),
            Leave::Recent(p) => self.open_path(p),
        }
    }

    /// Reponse a la question : 2 enregistrer puis continuer, 1 continuer sans enregistrer, 0 annuler.
    pub(crate) fn answer_leave(&mut self, choice: u8) {
        let Some(to) = self.win.confirm_leave.take() else { return };
        // enregistrement annule ou impossible : on reste sur le projet
        if choice == 0 || (choice == 2 && !self.save(false)) { return; }
        self.go_to(to);
    }

    /// Fenetre « Enregistrer le projet ? », avant d'en ouvrir un autre.
    pub(crate) fn leave_window(&mut self, ctx: &egui::Context) {
        let mut choice: Option<u8> = None;
        egui::Window::new(tr("Save the project?")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(ctx, |ui| {
            ui.label(tr("The project has unsaved changes."));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Save and continue")).clicked() { choice = Some(2); }
                if ui.button(tr("Continue without saving")).clicked() { choice = Some(1); }
                if ui.button(tr("Cancel")).clicked() { choice = Some(0); }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { choice = Some(0); }
        if let Some(c) = choice { self.answer_leave(c); }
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
            if ui.button(tr("Close")).clicked() { self.win.show_about = false; }
        });
        if !open { self.win.show_about = false; }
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
        if let (Some(pv), Ok(r)) = (self.win.sub_preview.as_mut(), &self.renderer) {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            let (ch, keep) = match self.model.videos.get_mut(pv.video) {
                Some(v) => subs_ui::preview_window(ctx, pv, v, r, &base),
                None => (false, false),
            };
            if ch { self.dirty = true; }
            if !keep { self.win.sub_preview = None; }
        }
        if let Some(pv) = self.win.audio_preview.as_mut() {
            if !pv.window(ctx) { self.win.audio_preview = None; }
        }
        if let Some(vi) = self.win.chapter_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.win.chapter_editor = chapters_ui::ChapterEditor::new(&self.model, vi, &base);
        }
        let res = self.win.chapter_editor.as_mut().map(|ed| chapters_ui::window(ctx, ed, &mut self.model));
        if let Some((ch, keep)) = res {
            if ch { self.dirty = true; self.bump(); }
            if !keep { self.win.chapter_editor = None; }
        }
        if let Some((page, item, menu)) = self.win.frame_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.win.frame_picker = frame_ui::FramePicker::new(&self.model, page, item, menu, &base);
        }
        if let Some((sheet, item)) = self.cover.frame_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.win.frame_picker = frame_ui::FramePicker::new_cover(&self.model, sheet, item, &base);
        }
        if let Some(vi) = self.win.thumb_request.take() {
            let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
            self.win.frame_picker = frame_ui::FramePicker::new_thumb(&self.model, vi, &base);
        }
        let on_cover = self.win.frame_picker.as_ref().is_some_and(|fp| fp.is_cover());
        let res = self.win.frame_picker.as_mut().map(|fp| frame_ui::window(ctx, fp, &mut self.model));
        if let Some((ch, keep)) = res {
            if ch { self.dirty = true; self.bump(); if on_cover { self.cover.edit_gen += 1; } }
            if !keep { self.win.frame_picker = None; }
        }
    }
}
