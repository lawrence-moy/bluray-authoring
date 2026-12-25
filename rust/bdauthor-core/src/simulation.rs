//! Lecteur simule : ce qui est a l'ecran (menu principal, ou une video avec ou sans son menu pop-up) et ce qui suit la validation
//! d'un bouton, comme sur le disque. L'interface (`sim_ui`) l'affiche et lui transmet les touches.
use crate::action::Step;
use crate::design::{PageDesign, PopupReturn};
use crate::editor::SimButton;
use std::time::Duration;

/// Une lecture en cours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Playing {
    /// `None` : « Tout lire », qui n'a pas de menu pop-up
    pub video: Option<usize>,
    /// instant de depart (s)
    pub from: f64,
    /// page du menu principal affichee a la fin
    pub back: usize,
    /// page du pop-up affichee par-dessus la video (`None` : ferme)
    pub popup: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    /// Page du menu principal.
    Menu(usize),
    Playing(Playing),
}

impl Screen {
    /// Ecran apres un bouton qui mene a `step` ; `None` si sa destination n'existe pas. `home` : page d'accueil ; `chapters` : instants
    /// des chapitres de la video en cours ; `menu_return` : ou mene « Menu principal » dans le pop-up affiche.
    pub fn after(self, step: Step, home: usize, chapters: &[f64], menu_return: PopupReturn) -> Option<Screen> {
        // lancee d'un pop-up, une video revient la ou revenait la video en cours
        let end = |back: crate::action::Back| match self { Screen::Playing(p) => p.back, Screen::Menu(_) => back.page(home) };
        Some(match (step, self) {
            (Step::Missing, _) => return None,
            (Step::Page(q), Screen::Menu(_)) => Screen::Menu(q),
            (Step::Page(q), Screen::Playing(p)) => Screen::Playing(Playing { popup: Some(q), ..p }),
            (Step::Play { video, start, back }, _) => Screen::Playing(Playing { video: Some(video), from: start.unwrap_or(0.0), back: end(back), popup: None }),
            (Step::PlayAll { back }, _) => Screen::Playing(Playing { video: None, from: 0.0, back: end(back), popup: None }),
            (Step::Seek(r), Screen::Playing(p)) => {
                let from = match r { None => 0.0, Some(r) => *chapters.get((r as usize).checked_sub(1)?)? };
                Screen::Playing(Playing { from, popup: None, ..p })
            }
            (Step::ClosePopup, Screen::Playing(p)) => Screen::Playing(Playing { popup: None, ..p }),
            (Step::MainMenu, Screen::Playing(p)) => Screen::Menu(match menu_return { PopupReturn::Home => home, PopupReturn::Origin => p.back }),
            // reglage : l'ecran ne change pas (les autres cas n'existent que dans un pop-up)
            (Step::Stay | Step::Seek(_) | Step::ClosePopup | Step::MainMenu, s) => s,
        })
    }
}

/// Lancement automatique d'une page affichee depuis `shown` : rang du bouton active et temps restant. `None` : la page n'en a pas, ou
/// l'element choisi n'est pas un bouton du disque (ignore a la generation). Les fleches et les reglages ne relancent pas le compte ;
/// le disque, lui, l'arrondit au nombre entier de passages du fond.
pub fn auto_launch(page: &PageDesign, buttons: &[SimButton], shown: Duration) -> Option<(usize, Duration)> {
    let idle = page.idle?;
    let k = buttons.iter().position(|b| idle.item != 0 && page.items[b.item].id == idle.item)?;
    Some((k, Duration::from_secs(idle.seconds as u64).saturating_sub(shown)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Back;

    #[test]
    fn du_menu_a_la_video_et_a_son_pop_up() {
        let go = |s: Screen, step| s.after(step, 2, &[0.0, 60.0], PopupReturn::Origin);
        // lecture lancee de la page 1, retour a cette page
        let s = go(Screen::Menu(1), Step::Play { video: 0, start: Some(5.0), back: Back::Page(1) }).unwrap();
        assert_eq!(s, Screen::Playing(Playing { video: Some(0), from: 5.0, back: 1, popup: None }));
        let Screen::Playing(p) = s else { unreachable!() };
        let open = Screen::Playing(Playing { popup: Some(0), ..p });
        assert_eq!(go(open, Step::Page(1)), Some(Screen::Playing(Playing { popup: Some(1), ..p })));
        assert_eq!(go(open, Step::Stay), Some(open));
        assert_eq!(go(open, Step::ClosePopup), Some(s));
        assert_eq!(go(open, Step::Seek(Some(2))), Some(Screen::Playing(Playing { from: 60.0, ..p })));
        assert_eq!(go(open, Step::Seek(None)), Some(Screen::Playing(Playing { from: 0.0, ..p })));
        assert_eq!(go(open, Step::Seek(Some(3))), None);
        assert_eq!(go(open, Step::Missing), None);
        // autre video, « Tout lire » : le retour reste celui de la video en cours, sans pop-up ouvert
        assert_eq!(go(open, Step::Play { video: 1, start: None, back: Back::Page(0) }), Some(Screen::Playing(Playing { video: Some(1), from: 0.0, back: 1, popup: None })));
        assert_eq!(go(open, Step::PlayAll { back: Back::Page(0) }), Some(Screen::Playing(Playing { video: None, from: 0.0, back: 1, popup: None })));
        // « Menu principal » : page d'origine ou accueil
        assert_eq!(go(open, Step::MainMenu), Some(Screen::Menu(1)));
        assert_eq!(open.after(Step::MainMenu, 2, &[], PopupReturn::Home), Some(Screen::Menu(2)));
        assert_eq!(go(Screen::Menu(0), Step::Play { video: 0, start: None, back: Back::Home }).map(|s| matches!(s, Screen::Playing(p) if p.back == 2)), Some(true));
    }
}
