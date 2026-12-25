//! Simulation de la telecommande dans l'editeur : fleches pour passer d'un bouton a l'autre (meme regle de voisinage que le disque),
//! Entree pour valider (etat « active » visible un instant), puis ouverture de la page visee ou lecture simulee de la video, ou la
//! touche P ouvre le menu pop-up. L'enchainement des ecrans est dans `bdauthor_core::simulation`.
//!
//! Le pop-up s'affiche comme dans l'editeur : `App::menu` passe au pop-up de la video tant qu'il est ouvert.
use crate::i18n::{tr, trf};
use crate::App;
use bdauthor_core::action::{resolve, ButtonAction, Place};
use bdauthor_core::design::{SlotReturn, SubChoice, Target};
use bdauthor_core::editor::{buttons_at, popup_mut, video_title, MenuId, PageInfo, PageRef, SimButton};
use bdauthor_core::simulation::{auto_launch, Playing, Screen};
use eframe::egui::{self, Color32, Key, Rect};
use std::time::{Duration, Instant};

/// Duree d'affichage de l'etat « active » avant d'executer l'action.
const PRESS: Duration = Duration::from_millis(350);

#[derive(Clone)]
pub(crate) struct Sim {
    /// bouton selectionne (indice dans la liste des boutons de la page)
    pub btn: usize,
    /// validation en cours (etat « active » affiche)
    pub pressed: Option<Instant>,
    /// lecture simulee, avec ou sans son pop-up
    pub playing: Option<Playing>,
    /// sous-titres choisis par un bouton : gardes d'une video a l'autre, comme par le lecteur
    pub sub: SubChoice,
    /// derniere touche (fermeture automatique du pop-up)
    pub touched: Instant,
    /// affichage de la page (lancement automatique)
    pub shown: Instant,
}

impl Default for Sim {
    fn default() -> Sim { Sim { btn: 0, pressed: None, playing: None, sub: SubChoice::Keep, touched: Instant::now(), shown: Instant::now() } }
}

impl App {
    /// Place d'une page dans son menu ; dans un pop-up, avec les chapitres de la video en cours.
    fn sim_place(&self, info: &PageInfo) -> Place {
        let popup = info.menu.is_popup();
        let chapters = if popup { self.popup_video().map(|v| self.video_chapters(v).len()) } else { None };
        Place { popup, page: info.page, pages: info.pages, home: self.home_page(), videos: self.model.videos.len(), chapters }
    }

    pub(crate) fn sim_page_buttons(&self, info: &PageInfo) -> Vec<SimButton> {
        let Some(d) = info.design(&self.model.designs) else { return vec![] };
        buttons_at(d, &self.model.designs.style, &self.sim_place(info))
    }

    /// Instants des chapitres de la video `v`.
    fn video_chapters(&self, v: usize) -> Vec<f64> {
        self.model.videos.get(v).map_or_else(Vec::new, |ve| ve.chapter_list(self.media.durations.get(&ve.file).copied()).into_iter().map(|c| c.0).collect())
    }

    /// Page d'accueil (touche TOP MENU) : celle choisie, sinon la page 1.
    fn home_page(&self) -> usize {
        match self.model.designs.home { Some(Target::Main(q)) if q < self.model.designs.free.len() => q, _ => 0 }
    }

    /// L'etat « active » est-il affiche ?
    pub(crate) fn sim_pressed(&self) -> bool {
        self.ed.sim.as_ref().map_or(false, |s| s.pressed.is_some())
    }

    /// Affiche `screen` : page du menu principal, video, ou page du pop-up de cette video.
    fn sim_show(&mut self, screen: Screen) {
        let (menu, page, playing) = match screen {
            Screen::Menu(q) => (MenuId::Main, q, None),
            Screen::Playing(p) => match (p.popup, p.video) {
                (Some(q), Some(v)) => {
                    self.ed.popup_preview = v;
                    (if self.model.designs.popup_custom.contains_key(&v) { MenuId::PopupOf(v) } else { MenuId::Popup }, q, Some(p))
                }
                _ => (MenuId::Main, p.back, Some(Playing { popup: None, ..p })),
            },
        };
        self.ed.menu = menu;
        self.ed.cur = Some(PageRef(page));
        if let Some(s) = self.ed.sim.as_mut() {
            s.btn = 0;
            s.pressed = None;
            s.playing = playing;
            s.touched = Instant::now();
            s.shown = s.touched;
        }
        self.ed.sel_item = None;
        self.ed.extra_sel.clear();
        self.ed.edit_gen += 1;
    }

    /// Fin de la simulation ; si le pop-up etait ouvert, l'editeur revient au menu principal.
    pub(crate) fn sim_quit(&mut self) {
        if let Some(p) = self.ed.sim.as_ref().and_then(|s| s.playing) { self.sim_show(Screen::Menu(p.back)); }
        self.ed.sim = None;
        self.ed.sel_item = None;
        self.ed.edit_gen += 1;
    }

    /// Texte d'une lecture simulee.
    fn sim_title(&self, p: &Playing, sub: SubChoice) -> String {
        let Some(v) = p.video else { return tr("Playing all videos in a row").to_string() };
        let subs = match sub {
            SubChoice::Keep => String::new(),
            SubChoice::Off => tr(" — no subtitles").to_string(),
            SubChoice::Lang(id) => {
                let name = self.model.language_name(id);
                let has = self.model.videos.get(v).map_or(false, |x| x.subs.iter().any(|t| t.lang_id == id));
                if has { trf!(" — subtitles: {}", name) } else { trf!(" — subtitles: {} (absent from this video: nothing is displayed)", name) }
            }
        };
        let title = video_title(&self.model, v);
        if p.from <= 0.0 { return trf!("Playing “{}”{}", title, subs); }
        let s = p.from.round() as i64;
        trf!("Playing “{}” from {}:{}{}", title, s / 60, format!("{:02}", s % 60), subs)
    }

    /// Execute l'action d'un bouton valide.
    fn sim_do(&mut self, info: &PageInfo, a: ButtonAction, ret: SlotReturn, sub: SubChoice) {
        // reglages : ce qui change est rappele
        if let Some(s) = self.ed.sim.as_mut().filter(|_| sub != SubChoice::Keep) { s.sub = sub; }
        match a {
            ButtonAction::Go(Target::Stay(_)) => {
                self.notice = match sub {
                    SubChoice::Keep => tr("Simulation: this button does nothing.").to_string(),
                    SubChoice::Off => tr("Simulation: subtitles hidden.").to_string(),
                    SubChoice::Lang(id) => trf!("Simulation: subtitles set to “{}”.", self.model.language_name(id)),
                };
            }
            ButtonAction::Go(Target::Audio(id, _)) => {
                let name = self.model.language_name(id);
                let has = self.model.videos.iter().any(|v| v.audio.iter().any(|t| t.lang_id == id));
                self.notice = if has { trf!("Simulation: audio language set to “{}”.", name) } else { trf!("Simulation: no video has audio in “{}”: nothing changes.", name) };
            }
            _ => {}
        }
        let playing = self.ed.sim.as_ref().and_then(|s| s.playing);
        let now = playing.map_or(Screen::Menu(info.page), Screen::Playing);
        let chapters = playing.and_then(|p| p.video).map(|v| self.video_chapters(v)).unwrap_or_default();
        let menu_return = popup_mut(&mut self.model.designs, info.menu).map(|p| p.menu_return).unwrap_or_default();
        let at = self.sim_place(info);
        match now.after(resolve(a, ret, &at), at.home, &chapters, menu_return) {
            // reglage sans page de sortie : la page reste telle quelle, bouton selectionne compris
            Some(s) if s == now => self.ed.edit_gen += 1,
            Some(s) => self.sim_show(s),
            None => self.notice = tr("Simulation: this button's destination does not exist.").into(),
        }
    }

/// Dessin et commandes de la simulation par-dessus l'apercu (`rect` : zone de l'apercu, `k` : pixels d'ecran par pixel du plan 1920).
    pub(crate) fn sim_ui(&mut self, ctx: &egui::Context, info: &PageInfo, resp: &egui::Response, painter: &egui::Painter, rect: Rect, k: f32) {
        let Some(mut sim) = self.ed.sim.clone() else { return };
        // les touches vont a la simulation, pas a un bouton de l'interface qui aurait garde le focus
        ctx.memory_mut(|m| if let Some(id) = m.focused() { m.surrender_focus(id) });
        let help = |painter: &egui::Painter, text: &str| {
            let r = Rect::from_min_max(rect.left_bottom() - egui::vec2(0.0, 26.0), rect.right_bottom());
            painter.rect_filled(r, 0.0, Color32::from_black_alpha(170));
            painter.text(r.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(14.0), Color32::WHITE);
        };
        let keys = ctx.input(|i| {
            (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight),
             i.key_pressed(Key::Enter) || i.key_pressed(Key::Space), i.key_pressed(Key::Escape), i.key_pressed(Key::Home) || i.key_pressed(Key::M), i.key_pressed(Key::P))
        });
        let (up, down, left, right, ok, esc, top_menu, pop_up) = keys;
        // touche TOP MENU (Origine ou M) : accueil, meme pendant une lecture
        if top_menu {
            self.sim_show(Screen::Menu(self.home_page()));
            return;
        }

        // lecture simulee d'une video
        if let Some(p) = sim.playing.filter(|p| p.popup.is_none()) {
            let has_popup = p.video.is_some_and(|v| self.model.designs.popup_for(v).is_some());
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(220));
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, format!("▶  {}", self.sim_title(&p, sim.sub)), egui::FontId::proportional(22.0), Color32::WHITE);
            help(painter, if has_popup { tr("P: pop-up menu · End of the video: Enter, Esc or click") } else { tr("End of the video: Enter, Esc or click") });
            if pop_up {
                if has_popup { self.sim_show(Screen::Playing(Playing { popup: Some(0), ..p })); }
                else if p.video.is_none() { self.notice = tr("Simulation: “Play all” has no pop-up menu.").into(); }
                else { self.notice = tr("Simulation: this video has no pop-up menu.").into(); }
            } else if ok || esc || resp.clicked() {
                self.sim_show(Screen::Menu(p.back));
            }
            return;
        }
        // menu pop-up : P ou Echap le ferme, ainsi que le delai sans touche
        if let Some(p) = sim.playing {
            if up || down || left || right || ok || resp.clicked() { sim.touched = Instant::now(); }
            let wait = popup_mut(&mut self.model.designs, info.menu).and_then(|p| p.timeout_s).map(|t| Duration::from_secs(t as u64));
            let left_s = wait.map(|w| w.saturating_sub(sim.touched.elapsed()));
            if pop_up || esc || left_s.is_some_and(|l| l.is_zero()) {
                self.sim_show(Screen::Playing(Playing { popup: None, ..p }));
                return;
            }
            if let Some(l) = left_s { ctx.request_repaint_after(l); }
        }

        let buttons = self.sim_page_buttons(info);
        if buttons.is_empty() {
            help(painter, tr("No button on this page · Esc: quit the simulation"));
            self.ed.sel_item = None;
            if esc { self.sim_quit(); } else { self.ed.sim = Some(sim); }
            return;
        }
        if sim.btn >= buttons.len() { sim.btn = 0; }

        let mut action = None;
        if let Some(t) = sim.pressed {
            if t.elapsed() >= PRESS {
                sim.pressed = None;
                action = Some((buttons[sim.btn].action, buttons[sim.btn].ret, buttons[sim.btn].sub));
            } else {
                ctx.request_repaint_after(PRESS.saturating_sub(t.elapsed()));
            }
        } else if esc {
            self.sim_quit();
            return;
        } else {
            let n = buttons[sim.btn].neighbors;
            if up { sim.btn = n.0; } else if down { sim.btn = n.1; } else if left { sim.btn = n.2; } else if right { sim.btn = n.3; }
            if ok { sim.pressed = Some(Instant::now()); ctx.request_repaint_after(PRESS); }
            // clic : selection et validation du bouton sous la souris
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (px, py) = ((pos.x - rect.min.x) / k, (pos.y - rect.min.y) / k);
                    if let Some(j) = buttons.iter().rposition(|b| px >= b.rect.0 as f32 && px < (b.rect.0 + b.rect.2) as f32 && py >= b.rect.1 as f32 && py < (b.rect.1 + b.rect.3) as f32) {
                        sim.btn = j;
                        sim.pressed = Some(Instant::now());
                        ctx.request_repaint_after(PRESS);
                    }
                }
            }
        }
        // lancement automatique de la page (un pop-up n'en a pas) : comme sur le disque, l'effet du bouton sans l'etat « active »
        let mut auto_left = None;
        if sim.playing.is_none() && sim.pressed.is_none() && action.is_none() {
            let left = info.design(&self.model.designs).and_then(|d| auto_launch(d, &buttons, sim.shown.elapsed()));
            if let Some((n, l)) = left {
                if l.is_zero() {
                    action = Some((buttons[n].action, buttons[n].ret, buttons[n].sub));
                    sim.shown = Instant::now();
                } else {
                    auto_left = Some(l.as_secs_f64().ceil() as u64);
                    // au prochain changement de seconde
                    ctx.request_repaint_after(Duration::from_nanos(u64::from(l.subsec_nanos()).max(10_000_000)));
                }
            }
        }
        self.ed.sel_item = Some(buttons[sim.btn].item);
        let (btn, popup) = (sim.btn + 1, sim.playing.is_some());
        self.ed.sim = Some(sim);
        let auto = auto_left.map_or(String::new(), |s| trf!(" · Automatic launch in {} s", s));
        help(painter, &if popup { trf!("Pop-up menu · button {} of {} · Arrows: move · Enter: confirm · P or Esc: close it · M: TOP MENU", btn, buttons.len()) }
            else { trf!("Simulation · button {} of {} · Arrows: move · Enter: confirm · M: TOP MENU · Esc: quit the simulation", btn, buttons.len()) + &auto });
        if let Some((a, ret, sub)) = action {
            self.sim_do(info, a, ret, sub);
        }
    }
}
