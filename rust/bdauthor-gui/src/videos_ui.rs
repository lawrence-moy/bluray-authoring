//! Onglet « Videos » : liste des videos du projet a gauche, reglages de la video choisie au centre.
use crate::i18n::{tr, trf};
use crate::{audio_ui, delete_button, duration_text, subs_ui, symbol_button, App, VideoDrag};
use bdauthor_core::model::{ChapterEntry, VideoEntry};
use bdauthor_core::ffmpeg::Tools;
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

impl App {
    /// Liste des videos : choix, ordre, ajout, rechargement et retrait.
    pub(crate) fn videos_panel(&mut self, ctx: &egui::Context, busy: bool) {
        egui::SidePanel::left("videos").resizable(true).default_width(320.0).show(ctx, |ui| {
            ui.heading(tr("Videos"));
            ui.add_enabled_ui(!busy, |ui| {
                if ui.button(tr("Add videos…")).clicked() { self.add_videos(); }
            });
            ui.separator();
            // (rang, Some(destination)) : deplacement par glisser-deposer ; (rang, None) : retrait
            let mut op: Option<(usize, Option<usize>)> = None;
            let mut reload: Option<String> = None;
            let mut ask: Option<usize> = None;
            let mut rows: Vec<egui::Rect> = Vec::new();
            let list = egui::ScrollArea::vertical().id_salt("liste_videos").auto_shrink([false, false]).show(ui, |ui| {
                for (i, v) in self.model.videos.iter().enumerate() {
                    let label = if v.title.is_empty() { Path::new(&v.file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { v.title.clone() };
                    let r = ui.horizontal(|ui| {
                        if busy {
                            ui.label(egui::RichText::new("☰").weak());
                        } else {
                            let _ = ui.dnd_drag_source(egui::Id::new(("video", i)), VideoDrag(i), |ui| ui.label(egui::RichText::new("☰").strong()))
                                .response.on_hover_text(tr("Drag to change the order of the videos"));
                        }
                        // les boutons gardent leur place : le nom est raccourci pour tenir dans la largeur du panneau
                        let max_chars = ((ui.available_width() - 66.0).max(60.0) / 7.0) as usize;
                        let full = match self.media.durations.get(&v.file) {
                            Some(d) => format!("{:>2}. {} ({})", i + 1, label, duration_text(*d)),
                            None if self.media.probe_failed.contains(&v.file) => trf!("{}. {} (unknown)", format!("{:>2}", i + 1), label),
                            None => format!("{:>2}. {}", i + 1, label),
                        };
                        let shown = if full.chars().count() > max_chars { format!("{}…", full.chars().take(max_chars.saturating_sub(1)).collect::<String>()) } else { full.clone() };
                        if ui.selectable_label(self.sel == Some(i), shown).on_hover_text(format!("{full}\n{}", v.file)).clicked() { self.sel = Some(i); }
                        // boutons alignes a droite, de meme taille : retrait a l'extremite, rechargement a sa gauche
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(!busy, |ui| {
                                if delete_button(ui, tr("Remove this video")) { ask = Some(i); }
                                if symbol_button(ui, "↻", tr("Reload this video (re-read the duration, tracks and thumbnails)")) { reload = Some(v.file.clone()); }
                            });
                        });
                    }).response;
                    rows.push(r.rect);
                }
            });
            if let Some(i) = ask { self.win.confirm_remove = Some(i); }
            if let Some(f) = reload { self.forget_video(&f); }
            // glisser-deposer (meme mecanique que la liste des pages) : une ligne bleue montre la place d'arrivee
            let area = list.inner_rect;
            if let (Some(drag), Some(pos)) = (egui::DragAndDrop::payload::<VideoDrag>(ctx), ctx.pointer_hover_pos()) {
                if area.expand(8.0).contains(pos) && !rows.is_empty() {
                    let r = rows.iter().filter(|rect| rect.center().y < pos.y).count();
                    let y = if r < rows.len() { rows[r].top() } else { rows[rows.len() - 1].bottom() };
                    ui.painter().hline(area.x_range(), y, egui::Stroke::new(2.5_f32, egui::Color32::from_rgb(90, 170, 255)));
                    if ui.input(|i| i.pointer.any_released()) {
                        egui::DragAndDrop::clear_payload(ctx);
                        let from = drag.0;
                        let to = if r > from { r - 1 } else { r };
                        if to != from { op = Some((from, Some(to))); }
                    }
                }
            }
            // confirmation avant de retirer une video
            if let Some(i) = self.confirm_remove_window(ctx) { op = Some((i, None)); }
            if let Some((i, dest)) = op { self.move_or_remove(i, dest); }
        });
    }

    /// Oublie tout ce qui a ete lu dans le fichier `f` : il sera sonde a nouveau.
    fn forget_video(&mut self, f: &str) {
        self.media.durations.remove(f);
        self.media.probe_failed.remove(f);
        self.media.video_sizes.remove(f);
        self.media.sub_probes.remove(f);
        self.media.audio_probes.remove(f);
        self.media.thumbs.retain(|(k, _), _| k != f);
        self.media.frames.retain(|(k, _), _| k != f);
        let pp = format!("P|{f}");
        let tp = format!("T|{f}|");
        let fp = format!("F|{f}|");
        self.media.requested.retain(|k| *k != pp && !k.starts_with(&tp) && !k.starts_with(&fp));
        self.ed.edit_gen += 1;
    }

    /// Confirmation avant de retirer une video ; retourne son rang si le retrait est confirme.
    fn confirm_remove_window(&mut self, ctx: &egui::Context) -> Option<usize> {
        let i = self.win.confirm_remove?;
        let mut removed = None;
        match self.model.videos.get(i) {
            None => self.win.confirm_remove = None,
            Some(v) => {
                let name = if v.title.is_empty() { Path::new(&v.file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { v.title.clone() };
                let (n_ch, n_sub, n_aud) = (v.chapters.len(), v.subs.len(), v.audio.len());
                let mut answer: Option<bool> = None;
                egui::Window::new(tr("Remove the video?")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.label(trf!("“{}” will be removed from the project.", name));
                    if n_ch + n_sub + n_aud > 0 {
                        ui.label(trf!("Its settings will be lost: {} chapter(s), {} subtitle track(s), {} audio track(s).", n_ch, n_sub, n_aud));
                    }
                    ui.label(egui::RichText::new(tr("The video file is not deleted from disk.")).weak());
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Remove")).clicked() { answer = Some(true); }
                        if ui.button(tr("Cancel")).clicked() { answer = Some(false); }
                    });
                });
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { answer = Some(false); }
                match answer {
                    Some(true) => { removed = Some(i); self.win.confirm_remove = None; }
                    Some(false) => self.win.confirm_remove = None,
                    None => {}
                }
            }
        }
        removed
    }

    /// Deplace la video `i` au rang `dest`, ou la retire du projet (`None`).
    pub(crate) fn move_or_remove(&mut self, i: usize, dest: Option<usize>) {
        match dest {
            Some(to) => {
                // echanges successifs : les vignettes et liens des pages suivent leur video
                if to > i { for k in i..to { self.model.swap_videos(k, k + 1); } } else { for k in (to..i).rev() { self.model.swap_videos(k, k + 1); } }
                // la selection suit la video deplacee (ou celle decalee par le deplacement)
                let rank = |s: usize| if s == i { to } else if i < s && s <= to { s - 1 } else if to <= s && s < i { s + 1 } else { s };
                self.sel = self.sel.map(rank);
                self.win.follow_videos(|s| Some(rank(s)));
            }
            None => {
                self.model.remove_video(i);
                self.win.follow_videos(|s| if s == i { None } else { Some(if s > i { s - 1 } else { s }) });
                self.sel = if self.model.videos.is_empty() { None } else { Some(i.min(self.model.videos.len() - 1)) };
            }
        }
        self.dirty = true;
        self.reset_editor();
    }

    /// Reglages de la video choisie : titre, vignette, audio, sous-titres et chapitres.
    pub(crate) fn video_central(&mut self, ctx: &egui::Context, busy: bool) {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    let mut changed = false;
                    let sub_base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
                    // vignettes liees a chaque chapitre de la video selectionnee : (identifiant, nombre)
                    let chapter_uses: Vec<(u32, usize)> = self.sel.and_then(|i| self.model.videos.get(i).map(|v| v.chapters.iter().map(|c| (c.id, self.model.designs.chapter_uses(i, c.id))).collect::<Vec<_>>())).unwrap_or_default();
                    // duree de la video selectionnee (si connue) : borne des instants de chapitre et de vignette
                    let max_t: f64 = self.sel.and_then(|i| self.model.videos.get(i)).and_then(|v| self.media.durations.get(&v.file).copied()).filter(|d| *d > 0.0).unwrap_or(1.0e6);
                    // cadence de la video selectionnee (25 i/s tant qu'elle n'est pas connue) : timecode hh:mm:ss:ii des chapitres
                    let fps: f64 = self.sel.and_then(|i| self.model.videos.get(i)).and_then(|v| self.media.video_sizes.get(&v.file)).map(|x| x.1).filter(|f| *f >= 1.0).unwrap_or(bdauthor_core::timecode::DEFAULT_FPS);
                    if let Some(v) = self.sel.and_then(|i| self.model.videos.get_mut(i)) {
                        ui.heading(tr("Selected video"));
                        ui.label(egui::RichText::new(&v.file).weak());
                        ui.horizontal(|ui| {
                            ui.label(tr("Title in the menu:"));
                            changed |= ui.text_edit_singleline(&mut v.title).changed();
                        });
                        if let Some(d) = detected_video_format(&sub_base, &v.file) { ui.label(egui::RichText::new(d).weak()); }
                        ui.horizontal(|ui| {
                            let mut on = v.thumb_s.is_some();
                            if ui.checkbox(&mut on, tr("Alternative thumbnail")).on_hover_text(tr("Unchecked: image taken automatically. Checked: image taken at the chosen moment of the video.")).changed() {
                                v.thumb_s = if on { Some(v.thumb_s.unwrap_or(1.0)) } else { None };
                                changed = true;
                            }
                            if let Some(t) = v.thumb_s { ui.label(egui::RichText::new(format!("{} ({:.1} s)", duration_text(t), t)).weak()); }
                            if ui.button(tr("Choose the image…")).on_hover_text(tr("Opens a window with the video, playback and a timeline, to choose the moment of the thumbnail")).clicked() { self.win.thumb_request = self.sel; }
                        });
                        ui.separator();
                        let mut want_listen = None;
                        changed |= audio_ui::panel(ui, v, &mut self.model.languages, &mut self.media.audio_probes, &sub_base, &mut want_listen);
                        if let (Some(k), Some(vi)) = (want_listen, self.sel) {
                            if let Some(t) = v.audio.get(k) {
                                let (file, stream) = audio_ui::source_of(&v.file, t, &sub_base);
                                let what = match &t.source {
                                    bdauthor_core::audio::AudioSource::File(f) => Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.clone()),
                                    bdauthor_core::audio::AudioSource::Embedded(n) => trf!("embedded track no. {}", n + 1),
                                };
                                // reglage du niveau : normalisation (de la piste ou du projet) ou gain manuel, sauf piste recopiee
                                let mut cfg = t.clone();
                                cfg.normalize = Some(t.normalize.unwrap_or(self.model.normalize_audio) && !t.format.is_copy());
                                let level = cfg.gain_filter().map(|_| {
                                    let d = if cfg.normalize == Some(true) { tr("normalization").to_string() } else { format!("{:+.1} dB", cfg.gain_db) };
                                    (cfg.clone(), d)
                                });
                                self.win.audio_preview = Some(audio_ui::AudioPreview::new(vi, k, format!("{} — {}", k + 1, what), &file, Some(stream), level));
                            }
                        }
                        ui.separator();
                        let mut want_preview = None;
                        // cadence de la video (sondee) : sert de cadence par defaut aux sous-titres a temps en images
                        let auto_fps = self.media.video_sizes.get(&v.file).and_then(|x| bdauthor_core::subtitle::plausible_fps(x.1));
                        let subs_before: Vec<_> = v.subs.iter().map(|t| t.source.clone()).collect();
                        changed |= subs_ui::panel(ui, v, &mut self.model.languages, &mut self.media.sub_probes, &sub_base, &mut want_preview, auto_fps);
                        // une piste retiree ou deplacee change les rangs : la fenetre d'apercu (ouverte sur un rang) est fermee
                        if !v.subs.iter().map(|t| &t.source).zip(&subs_before).all(|(a, b)| a == b) || v.subs.len() < subs_before.len() {
                            if self.win.sub_preview.as_ref().map_or(false, |p| Some(p.video) == self.sel) { self.win.sub_preview = None; }
                        }
                        if let (Some(k), Some(vi)) = (want_preview, self.sel) {
                            let file = if Path::new(&v.file).is_absolute() { PathBuf::from(&v.file) } else { sub_base.join(&v.file) };
                            if let Some(t) = v.subs.get(k) { self.win.sub_preview = Some(subs_ui::SubPreview::new(vi, k, t, &file, &sub_base, auto_fps)); }
                        }
                        ui.separator();
                        changed |= chapters_list(ui, v, &chapter_uses, max_t, fps);
                        if ui.button(tr("Chapter editor…")).on_hover_text(tr("Opens a window with the video image by image, playback and a timeline, to place the chapters and choose the thumbnail images.")).clicked() { self.win.chapter_request = self.sel; }
                        ui.separator();
                    } else {
                        ui.label(tr("Add videos then select one to set its title, thumbnail and chapters."));
                        ui.separator();
                    }

                    // fond, musique et ouverture des menus : fenetre Edition > Projet (onglets « Style des pages » et « Général »)
                    // « vignettes par page generee » retire de l'interface : seules les pages personnalisees sont utilisees (la valeur
                    // eventuelle du fichier reste lue pour la premiere conversion d'un ancien projet)
                    if changed {
                        self.dirty = true;
                    }
                });
            });
        });
    }
}

/// Chapitres de la video `v`. `chapter_uses` : vignettes liees a chaque chapitre (identifiant, nombre) ; `max_t` : borne des instants.
/// Retourne vrai si le projet a change.
fn chapters_list(ui: &mut egui::Ui, v: &mut VideoEntry, chapter_uses: &[(u32, usize)], max_t: f64, fps: f64) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tr("Chapters")).strong().size(17.0));
        crate::help(ui, tr("Chapter marks: next / previous keys of the remote control, chapter thumbnails, start pages.

A chapter thumbnail (page) can be linked to one of them, or create one."));
    });
    if v.auto_s.is_some() {
        // ancienne option (repères automatiques) : plus proposée, mais un projet existant peut encore l'utiliser
        ui.horizontal(|ui| {
            ui.colored_label(egui::Color32::from_rgb(230, 170, 60), tr("This project uses old automatic marks."));
            if ui.small_button(tr("Remove them")).clicked() { v.auto_s = None; changed = true; }
        });
    }
    let mut del = None;
    for (k, c) in v.chapters.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            changed |= ui.add(egui::DragValue::new(&mut c.t).speed(1.0).range(0.0..=max_t)
                .custom_formatter(move |t, _| bdauthor_core::timecode::format(t, fps))
                .custom_parser(move |s| bdauthor_core::timecode::parse(s, fps)))
                .on_hover_text(tr("Time of the chapter: hh:mm:ss:ff (ff = frame number in the second). Drag, or type a timecode or a number of seconds.")).changed();
            if max_t < 1.0e6 { ui.label(egui::RichText::new(format!("/ {}", bdauthor_core::timecode::format(max_t, fps))).monospace().weak()).on_hover_text(tr("Total duration of the video")); }
            changed |= ui.add(egui::TextEdit::singleline(&mut c.title).hint_text(tr("name (optional)"))).changed();
            if let Some(n) = chapter_uses.iter().find(|u| u.0 == c.id).map(|u| u.1).filter(|n| *n > 0) {
                ui.label(egui::RichText::new(trf!("{} thumbnail{}", n, if n > 1 { "s" } else { "" })).weak()).on_hover_text(tr("Page thumbnails linked to this chapter: they follow its time. If you remove the chapter, they keep their time."));
            }
            if ui.small_button(tr("Remove")).clicked() { del = Some(k); }
        });
    }
    changed |= confirm_chapter_removal(ui, v, del, chapter_uses, fps);
    if ui.button(tr("Add a chapter")).clicked() {
        let t = v.chapters.iter().map(|c| c.t).fold(f64::NEG_INFINITY, f64::max);
        let t = if t.is_finite() { (t + 60.0).min(max_t) } else { 0.0 };
        let id = v.next_chapter_id();
        v.chapters.push(ChapterEntry { id, t, title: String::new() });
        changed = true;
    }
    changed
}

/// Confirmation avant de retirer un chapitre ; `del` : rang dont le retrait vient d'etre demande.
fn confirm_chapter_removal(ui: &mut egui::Ui, v: &mut VideoEntry, del: Option<usize>, chapter_uses: &[(u32, usize)], fps: f64) -> bool {
    let mut changed = false;
    // retrait d'un chapitre : confirmation (le rang en attente est garde dans la memoire d'egui)
    let ask_id = egui::Id::new("confirmer_retrait_chapitre");
    if let Some(k) = del { ui.ctx().data_mut(|d| d.insert_temp(ask_id, k)); }
    if let Some(k) = ui.ctx().data(|d| d.get_temp::<usize>(ask_id)) {
        match v.chapters.get(k) {
            None => ui.ctx().data_mut(|d| d.remove::<usize>(ask_id)),
            Some(c) => {
                let at = bdauthor_core::timecode::format(c.t, fps);
                let what = if c.title.is_empty() { at } else { format!("{} — {}", at, c.title) };
                let linked = chapter_uses.iter().find(|u| u.0 == c.id).map_or(0, |u| u.1);
                let mut answer: Option<bool> = None;
                egui::Window::new(tr("Remove the chapter?")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                    ui.label(trf!("Chapter {} (“{}”) will be removed from the video.", k + 1, what));
                    if linked > 0 { ui.label(egui::RichText::new(tr("Page thumbnails linked to this chapter: they follow its time. If you remove the chapter, they keep their time.")).weak()); }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Remove")).clicked() { answer = Some(true); }
                        if ui.button(tr("Cancel")).clicked() { answer = Some(false); }
                    });
                });
                if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) { answer = Some(false); }
                if let Some(yes) = answer {
                    if yes { v.chapters.remove(k); changed = true; }
                    ui.ctx().data_mut(|d| d.remove::<usize>(ask_id));
                }
            }
        }
    }
    changed
}

        thread_local! {
            static VIDEO_FORMATS: std::cell::RefCell<HashMap<PathBuf, Option<String>>> = std::cell::RefCell::new(HashMap::new());
        }

        /// Format detecte d'une video, en clair : « H.264 High@4.1 · 1920×1080 · 23.976 i/s · MKV » (sonde ffprobe faite une seule fois par fichier).
        fn detected_video_format(base: &Path, file: &str) -> Option<String> {
            let q = Path::new(file);
            let p = if q.is_absolute() { q.to_path_buf() } else { base.join(q) };
            if let Some(r) = VIDEO_FORMATS.with(|c| c.borrow().get(&p).cloned()) { return r; }
            let r = if p.is_file() {
                Tools::locate().ok().and_then(|t| bdauthor_core::ffmpeg::probe(&t, &p).ok()).map(|i| {
                    let codec = match i.codec.as_str() {
                        "h264" => "H.264".to_string(),
                        "hevc" => "H.265 (HEVC)".to_string(),
                        "mpeg2video" => "MPEG-2".to_string(),
                        "vc1" => "VC-1".to_string(),
                        "av1" => "AV1".to_string(),
                        "vp9" => "VP9".to_string(),
                        "mpeg4" => "MPEG-4".to_string(),
                        c => c.to_ascii_uppercase(),
                    };
                    let mut s = codec;
                    if !i.profile.is_empty() { s.push_str(&format!(" {}", i.profile)); }
                    if i.level > 0 { s.push_str(&format!("@{}.{}", i.level / 10, i.level % 10)); }
                    s.push_str(&format!(" · {}×{}", i.width, i.height));
                    if i.fps_den > 0 { s.push_str(&format!(" · {}{}", (i.fps_num as f64 / i.fps_den as f64 * 1000.0).round() / 1000.0, tr(" fps"))); }
                    if !i.pix_fmt.is_empty() { s.push_str(&format!(" · {}", i.pix_fmt)); }
                    if let Some(e) = p.extension().and_then(|e| e.to_str()) { s.push_str(&format!(" · {}", e.to_ascii_uppercase())); }
                    s
                })
            } else { None };
            VIDEO_FORMATS.with(|c| c.borrow_mut().insert(p, r.clone()));
            r
        }
