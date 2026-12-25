//! Fenetre « Generer le disque » : bouton de generation, progression, resultat, gravure et journal de la construction.
use crate::i18n::{tr, trf};
use crate::{burn, duration_text, os_window, App, Msg};
use bdauthor_core::ffmpeg::FfmpegProgress;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Instant;

/// Construction du disque : fenetre, avancement, journal et resultat.
pub(crate) struct BuildUi {
    /// fenetre « Generer le disque » (journal de construction)
    pub(crate) open: bool,
    /// construction : avancement detaille de ffmpeg et heure de depart (temps ecoule, fin estimee)
    pub(crate) ffmpeg_detail: Option<bdauthor_core::ffmpeg::FfmpegProgress>,
    pub(crate) t0: Option<std::time::Instant>,
    pub(crate) log: Vec<String>,
    pub(crate) progress: f32,
    pub(crate) rx: Option<Receiver<Msg>>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) result: Option<(bool, String)>,
    /// image ISO de la derniere generation, et resultat du dernier envoi au graveur
    pub(crate) iso: Option<PathBuf>,
    pub(crate) burn_msg: Option<(bool, String)>,
}

impl Default for BuildUi {
    fn default() -> Self {
        BuildUi {
            open: false,
            ffmpeg_detail: None,
            t0: None,
            log: vec![],
            progress: 0.0,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            result: None,
            iso: None,
            burn_msg: None,
        }
    }
}

impl App {
    /// Fenetre de generation.
    pub(crate) fn build_window(&mut self, ctx: &egui::Context, busy: bool) {
        let mut open = true;
        let (mut start, mut cancel_req, mut burn_req) = (false, false, false);
        let can_build = !self.model.videos.is_empty();
        // image prete a graver : generation reussie qui a produit une image
        let iso_ready = (!busy && self.build.result.as_ref().is_some_and(|r| r.0)).then(|| self.build.iso.clone()).flatten()
            .and_then(|p| std::fs::metadata(&p).ok().map(|m| (p, m.len())));
        let burn_msg = self.build.burn_msg.clone();
        {
            let (progress, result, log) = (self.build.progress, &self.build.result, &self.build.log);
            let (detail, t0) = (self.build.ffmpeg_detail, self.build.t0);
            os_window(ctx, "generation_disque", tr("Build the disc"), [760.0, 520.0], &mut open, &mut |ui| {
                ui.horizontal(|ui| {
                    if busy {
                        if ui.button(tr("Cancel")).clicked() { cancel_req = true; }
                        ui.add(egui::ProgressBar::new(progress).text(format!("{:.1} %", progress * 100.0)).desired_width(360.0));
                    } else if ui.add_enabled(can_build, egui::Button::new(tr("Build the disc…"))).clicked() {
                        start = true;
                    }
                });
                    if busy { progress_ui(ui, progress, log, detail, t0); }
                if let Some((ok, text)) = result {
                    let col = if *ok { egui::Color32::from_rgb(90, 200, 120) } else { egui::Color32::from_rgb(230, 100, 90) };
                    ui.colored_label(col, text);
                }
                if let Some((iso, bytes)) = &iso_ready {
                    ui.horizontal_wrapped(|ui| {
                        let ok = burn::available();
                        let b = ui.add_enabled(ok, egui::Button::new(tr("Burn…")));
                        let b = if ok { b.on_hover_text(tr("Sends the image to the Windows disc image burner, which asks for the drive and burns the disc.")) } else { b.on_disabled_hover_text(burn::unavailable_reason()) };
                        if b.clicked() { burn_req = true; }
                        let name = iso.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let size = format!("{:.2}", *bytes as f64 / 1e9);
                        let disc = match burn::disc_for(*bytes) { Some(d) => trf!("fits on a {}", d), None => tr("too big for a Blu-ray disc").to_string() };
                        ui.label(egui::RichText::new(trf!("{} — {} GB, {}", name, crate::i18n::num(size), disc)).weak());
                    });
                }
                if let Some((ok, text)) = &burn_msg {
                    ui.colored_label(if *ok { egui::Color32::from_rgb(90, 200, 120) } else { egui::Color32::from_rgb(230, 100, 90) }, text);
                }
                ui.separator();
                egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                    for l in log { ui.monospace(l); }
                });
            });
        }
        self.build.open = open;
        if burn_req {
            if let Some((iso, _)) = &iso_ready {
                self.build.burn_msg = Some(match burn::burn(iso) {
                    Ok(()) => (true, tr("Disc image burner opened: choose the drive and start the burning.").to_string()),
                    Err(e) => (false, trf!("Cannot burn: {}", e)),
                });
            }
        }
        if cancel_req { self.build.cancel.store(true, Ordering::Relaxed); }
        if start { self.start_build(ctx); }
    }
}

/// Generation en cours : etape, temps ecoule, fin estimee et avancement de ffmpeg.
fn progress_ui(ui: &mut egui::Ui, progress: f32, log: &[String], detail: Option<FfmpegProgress>, t0: Option<Instant>) {
    // etape en cours (derniere ligne du journal), temps ecoule et fin estimee
    if let Some(step) = log.iter().rev().find(|l| !l.trim().is_empty()) { ui.label(egui::RichText::new(step.trim()).strong()); }
    if let Some(t0) = t0 {
        let el = t0.elapsed().as_secs_f64();
        let p = progress as f64;
        let eta = if p > 0.01 { trf!(" · end in about {}", duration_text(el * (1.0 - p) / p)) } else { String::new() };
        ui.label(trf!("Elapsed: {}{}", duration_text(el), eta));
    }
    // ffmpeg : position dans la video, images par seconde, vitesse, reste de cet encodage
    if let Some(d) = detail.filter(|d| d.duration_s > 0.0) {
        let left = d.remaining_s().map(|r| trf!(" · this encoding: about {} left", duration_text(r))).unwrap_or_default();
        ui.label(egui::RichText::new(trf!("ffmpeg: {} / {} · {} frames/s · speed ×{}{}", duration_text(d.time_s), duration_text(d.duration_s), format!("{:.0}", d.fps), format!("{:.2}", d.speed), left)).monospace());
        ui.add(egui::ProgressBar::new((d.time_s / d.duration_s).clamp(0.0, 1.0) as f32).desired_width(360.0).desired_height(6.0));
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
}
