//! Ce que fait un bouton de menu : seule description, partagee par le constructeur (`project`), la simulation de l'editeur
//! (`editor::sim_buttons`) et le verificateur (`coherence`).
//!
//! `button_action` : ce que l'element demande (`None` : pas de bouton sur le disque) ; `resolve` : ou cela mene depuis sa page.
use crate::design::{nav_applicable, Item, Kind, NavAction, SlotReturn, Target};

/// Page ou se trouve un bouton, et ce qu'il faut savoir du projet pour suivre ses destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// page d'un menu pop-up (les pages visees sont alors celles du meme pop-up)
    pub popup: bool,
    /// rang de la page (0-based) et nombre de pages du menu
    pub page: usize,
    pub pages: usize,
    /// page d'accueil du menu principal
    pub home: usize,
    /// nombre de videos du projet
    pub videos: usize,
    /// pop-up : nombre de chapitres de la video en cours, s'il est connu (une vignette d'un chapitre absent n'est pas sur le disque)
    pub chapters: Option<usize>,
}

/// Ce que demande un bouton.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ButtonAction {
    /// Destination choisie : page, video, reglage des sous-titres ou de l'audio.
    Go(Target),
    /// Lit une video depuis le debut.
    Play(usize),
    /// Lit une video depuis un instant (vignette de chapitre) : (video, secondes).
    PlayFrom(usize, f64),
    /// Vignette d'un pop-up : reprend la video en cours au chapitre de ce rang (1-based ; `None` = au debut).
    Seek(Option<u32>),
    /// Lit toutes les videos a la suite (« Tout lire »).
    PlayAll,
    /// Page precedente / suivante.
    Prev,
    Next,
    /// Ferme le menu pop-up.
    Close,
    /// Quitte la video pour le menu principal.
    MainMenu,
}

/// Page affichee a la fin d'une lecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back { Page(usize), Home }

impl Back {
    /// Rang de la page.
    pub fn page(self, home: usize) -> usize { match self { Back::Page(q) => q, Back::Home => home } }
}

/// Ou mene un bouton. Dans un pop-up, `back` ne sert pas : la fin de la lecture revient la ou revenait la video en cours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Rien ne s'ouvre (reglage sans page de sortie).
    Stay,
    /// Page du meme menu.
    Page(usize),
    /// Video depuis le debut, ou depuis un instant (secondes).
    Play { video: usize, start: Option<f64>, back: Back },
    PlayAll { back: Back },
    /// Voir `ButtonAction::Seek`.
    Seek(Option<u32>),
    ClosePopup,
    /// Du pop-up au menu principal (`Popup::menu_return`).
    MainMenu,
    /// La page ou la video visee n'existe pas (refuse par la validation du projet).
    Missing,
}

/// Action de l'element `it` sur le disque ; `None` s'il n'y est pas un bouton (decor, vignette sans video, « Suivant » de la
/// derniere page, bouton sans destination).
pub fn button_action(it: &Item, at: &Place) -> Option<ButtonAction> {
    match &it.kind {
        Kind::Slot { chapter, .. } if at.popup => {
            let absent = matches!((chapter, at.chapters), (Some(r), Some(n)) if *r == 0 || *r as usize > n);
            (!absent).then_some(ButtonAction::Seek(*chapter))
        }
        Kind::Slot { video, link, start, .. } => {
            let v = video.filter(|v| *v < at.videos)?;
            Some(match (link, start) {
                (Some(t), _) => ButtonAction::Go(*t),
                (None, Some(t)) => ButtonAction::PlayFrom(v, *t),
                (None, None) => ButtonAction::Play(v),
            })
        }
        Kind::Nav { action, .. } if !nav_applicable(*action, at.page, at.pages) => None,
        Kind::Nav { action, target, .. } => match action {
            NavAction::Prev => Some(ButtonAction::Prev),
            NavAction::Next => Some(ButtonAction::Next),
            NavAction::PlayAll => Some(ButtonAction::PlayAll),
            NavAction::Goto => target.map(ButtonAction::Go),
            NavAction::Close => Some(ButtonAction::Close),
            NavAction::MainMenu => Some(ButtonAction::MainMenu),
        },
        // image d'une video a choisir : rien a dessiner, donc pas de bouton (sauf avec ses propres images d'etats)
        Kind::Image { frame: Some(f), .. } if f.video.is_none_or(|v| v >= at.videos) && !it.look.skin.has_normal() => None,
        _ => it.link().map(ButtonAction::Go),
    }
}

/// Retour choisi par une vignette (la page d'origine pour les autres boutons).
pub fn slot_return(it: &Item) -> SlotReturn {
    if let Kind::Slot { ret, .. } = it.kind { ret } else { SlotReturn::Origin }
}

/// Ou mene l'action `a` d'un bouton place en `at` ; `ret` : voir `slot_return`.
pub fn resolve(a: ButtonAction, ret: SlotReturn, at: &Place) -> Step {
    let back = match ret {
        SlotReturn::Home => Back::Home,
        SlotReturn::Page(q) if q < at.pages => Back::Page(q),
        // page de retour supprimee : la page de la vignette
        SlotReturn::Origin | SlotReturn::Page(_) => Back::Page(at.page),
    };
    let page = |q: usize| if q < at.pages { Step::Page(q) } else { Step::Missing };
    let play = |video: usize, start: Option<f64>| if video < at.videos { Step::Play { video, start, back } } else { Step::Missing };
    match a {
        ButtonAction::Go(Target::Main(q)) => page(q),
        ButtonAction::Go(Target::Video(v)) => play(v, None),
        ButtonAction::Go(Target::Stay(e) | Target::Audio(_, e)) => e.map_or(Step::Stay, page),
        ButtonAction::Play(v) => play(v, None),
        ButtonAction::PlayFrom(v, t) => play(v, Some(t)),
        ButtonAction::Seek(r) => Step::Seek(r),
        ButtonAction::PlayAll => Step::PlayAll { back: Back::Page(at.page) },
        ButtonAction::Prev => at.page.checked_sub(1).map_or(Step::Missing, page),
        ButtonAction::Next => page(at.page + 1),
        // boutons de pop-up poses sur une page du menu principal : rien a fermer / deja dans le menu
        ButtonAction::Close => if at.popup { Step::ClosePopup } else { Step::Stay },
        ButtonAction::MainMenu => if at.popup { Step::MainMenu } else { page(at.home) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav(action: NavAction, target: Option<Target>) -> Item {
        let mut it = Item::text("", 0, 0, 100, 50, 20);
        it.kind = Kind::Nav { action, text: String::new(), target };
        it
    }
    const MENU: Place = Place { popup: false, page: 1, pages: 3, home: 2, videos: 2, chapters: None };
    const POPUP: Place = Place { popup: true, ..MENU };
    fn step(it: &Item, at: &Place) -> Option<Step> { button_action(it, at).map(|a| resolve(a, slot_return(it), at)) }

    #[test]
    fn navigation_depuis_un_menu_et_un_pop_up() {
        for at in [&MENU, &POPUP] {
            assert_eq!(step(&nav(NavAction::Prev, None), at), Some(Step::Page(0)));
            assert_eq!(step(&nav(NavAction::Next, None), at), Some(Step::Page(2)));
            assert_eq!(step(&nav(NavAction::Goto, None), at), None);
            assert_eq!(step(&nav(NavAction::Goto, Some(Target::Main(3))), at), Some(Step::Missing));
            assert_eq!(step(&nav(NavAction::Goto, Some(Target::Video(2))), at), Some(Step::Missing));
            assert_eq!(step(&nav(NavAction::Goto, Some(Target::Stay(None))), at), Some(Step::Stay));
            assert_eq!(step(&nav(NavAction::Goto, Some(Target::Audio(1, Some(2)))), at), Some(Step::Page(2)));
            assert_eq!(step(&nav(NavAction::PlayAll, None), at), Some(Step::PlayAll { back: Back::Page(1) }));
        }
        assert_eq!(step(&nav(NavAction::Next, None), &Place { page: 2, ..MENU }), None);
        assert_eq!(step(&nav(NavAction::Close, None), &MENU), Some(Step::Stay));
        assert_eq!(step(&nav(NavAction::MainMenu, None), &MENU), Some(Step::Page(2)));
        assert_eq!(step(&nav(NavAction::Close, None), &POPUP), Some(Step::ClosePopup));
        assert_eq!(step(&nav(NavAction::MainMenu, None), &POPUP), Some(Step::MainMenu));
    }

    #[test]
    fn vignettes() {
        let mut it = Item::video_slot(0, 0, 400, 260, 225, 1, Some(42.0), "");
        let play = |back| Some(Step::Play { video: 1, start: Some(42.0), back });
        assert_eq!(step(&it, &MENU), play(Back::Page(1)));
        for (r, back) in [(SlotReturn::Home, Back::Home), (SlotReturn::Page(0), Back::Page(0)), (SlotReturn::Page(9), Back::Page(1))] {
            if let Kind::Slot { ret, .. } = &mut it.kind { *ret = r; }
            assert_eq!(step(&it, &MENU), play(back));
        }
        // la destination choisie l'emporte ; video supprimee : pas de bouton
        if let Kind::Slot { link, .. } = &mut it.kind { *link = Some(Target::Main(0)); }
        assert_eq!(step(&it, &MENU), Some(Step::Page(0)));
        assert_eq!(step(&it, &Place { videos: 1, ..MENU }), None);
        // pop-up : toujours la video en cours
        if let Kind::Slot { video, chapter, .. } = &mut it.kind { (*video, *chapter) = (None, Some(3)); }
        assert_eq!(step(&it, &POPUP), Some(Step::Seek(Some(3))));
        assert_eq!(step(&it, &Place { chapters: Some(3), ..POPUP }), Some(Step::Seek(Some(3))));
        assert_eq!(step(&it, &Place { chapters: Some(2), ..POPUP }), None);
        assert_eq!(step(&it, &MENU), None);
    }
}
