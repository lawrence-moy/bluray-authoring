//! Raccourcis clavier communs a l'editeur de menus et a l'editeur de jaquette.
use eframe::egui::{Context, Event, InputState, Key, Modifiers};

/// Ctrl+Z : `Some(false)` (annuler) ; Ctrl+Y ou Ctrl+Maj+Z : `Some(true)` (refaire).
pub(crate) fn undo_redo(ctx: &Context) -> Option<bool> {
    ctx.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y) { return Some(true); }
        i.consume_key(Modifiers::COMMAND, Key::Z).then_some(false)
    })
}

/// (copier, couper, coller) : egui les transmet en evenements Copy / Cut / Paste (et non en touches). `mark` : texte que l'editeur
/// depose dans le presse-papiers du systeme a la copie ; « coller » n'est a lui que s'il l'y retrouve.
pub(crate) fn clipboard(ctx: &Context, mark: &str) -> (bool, bool, bool) {
    ctx.input_mut(|i| {
        let has = |i: &InputState, f: &dyn Fn(&Event) -> bool| i.events.iter().any(f);
        let copy = has(i, &|e| matches!(e, Event::Copy)) || i.consume_key(Modifiers::COMMAND, Key::C);
        let cut = has(i, &|e| matches!(e, Event::Cut)) || i.consume_key(Modifiers::COMMAND, Key::X);
        let paste = has(i, &|e| matches!(e, Event::Paste(t) if t == mark)) || i.consume_key(Modifiers::COMMAND, Key::V);
        (copy, cut, paste)
    })
}
