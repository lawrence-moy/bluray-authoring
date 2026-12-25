//! Saisie d'un texte directement sur la feuille de la jaquette, sans interface : curseur, selection, deplacements au clavier et
//! remplacement. Les positions sont des rangs de caracteres du texte saisi (champs `{...}` non remplaces).
use crate::rich::{after_edit, TextSpan};
use std::ops::Range;

/// Curseur dessine pour une position du texte saisi : ligne, abscisse le long de la ligne (texte a plat, pixels de l'apercu), haut
/// et bas du trait (mm depuis le coin de la feuille rognee).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub line: usize,
    pub along: f32,
    pub top: (f64, f64),
    pub bot: (f64, f64),
}

/// Curseurs des positions 0..=n du texte saisi (`None` a l'interieur d'un champ `{...}`, qui se deplace et s'efface d'un bloc).
/// Ils viennent de la derniere mise en page : le texte a pu changer depuis, une position hors liste est donc admise.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Carets(pub Vec<Option<Caret>>);

impl Carets {
    pub fn get(&self, r: usize) -> Option<Caret> { self.0.get(r).copied().flatten() }
    fn valid(&self, r: usize) -> bool { self.0.get(r).is_none_or(|c| c.is_some()) }
    fn prev(&self, r: usize) -> usize { (0..r).rev().find(|&q| self.valid(q)).unwrap_or(0) }
    fn next(&self, r: usize, n: usize) -> usize { (r + 1..=n).find(|&q| self.valid(q)).unwrap_or(n) }
    fn line(&self, r: usize) -> Option<usize> { self.get(r).map(|c| c.line) }
    /// Position dont le trait est le plus proche du point `p` (mm).
    pub fn nearest(&self, p: (f64, f64)) -> Option<usize> {
        self.0.iter().enumerate().filter_map(|(r, c)| c.map(|c| (r, crate::sheet_edit::seg_dist(p, c.top, c.bot)))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey { Left, Right, Up, Down, Home, End, Backspace, Delete, SelectAll }

/// Curseur et autre bout de la selection ; `goal` : abscisse visee par Haut et Bas.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextCursor {
    pub caret: usize,
    pub anchor: usize,
    goal: Option<f32>,
}

impl TextCursor {
    /// Selection de `anchor` a `caret`.
    pub fn select(anchor: usize, caret: usize) -> TextCursor { TextCursor { caret, anchor, goal: None } }

    pub fn sel(&self) -> Range<usize> { self.caret.min(self.anchor)..self.caret.max(self.anchor) }

    /// Ramene le curseur et la selection dans un texte de `n` caracteres.
    pub fn clamp(&mut self, n: usize) { (self.caret, self.anchor) = (self.caret.min(n), self.anchor.min(n)); }

    /// Clic en `r` : place le curseur (`extend` : etend la selection).
    pub fn go(&mut self, to: usize, extend: bool) {
        self.caret = to;
        if !extend { self.anchor = to; }
        self.goal = None;
    }

    pub fn selected(&self, text: &str) -> String { let r = self.sel(); text.chars().skip(r.start).take(r.len()).collect() }

    /// Remplace la selection par `s` ; la mise en forme suit.
    pub fn insert(&mut self, text: &mut String, spans: &mut Vec<TextSpan>, s: &str) { self.replace(text, spans, self.sel(), s); }

    fn replace(&mut self, text: &mut String, spans: &mut Vec<TextSpan>, r: Range<usize>, s: &str) {
        let new: String = text.chars().take(r.start).chain(s.chars()).chain(text.chars().skip(r.end)).collect();
        *spans = after_edit(spans, text, &new);
        *text = new;
        self.go(r.start + s.chars().count(), false);
    }

    /// Touche d'edition ou de deplacement (`shift` : etend la selection). Rend vrai si le texte a ete remplace.
    pub fn key(&mut self, key: TextKey, shift: bool, text: &mut String, spans: &mut Vec<TextSpan>, g: &Carets) -> bool {
        let n = text.chars().count();
        let sel = self.sel();
        let leave = !shift && !sel.is_empty();
        match key {
            TextKey::Backspace | TextKey::Delete => {
                let r = if !sel.is_empty() { sel }
                    else if key == TextKey::Backspace && self.caret > 0 { g.prev(self.caret)..self.caret }
                    else if key == TextKey::Delete && self.caret < n { self.caret..g.next(self.caret, n) }
                    else { return false };
                self.replace(text, spans, r, "");
                return true;
            }
            TextKey::SelectAll => (self.anchor, self.caret) = (0, n),
            // sans Maj, une selection se referme du cote de la fleche
            TextKey::Left => self.go(if leave { sel.start } else { g.prev(self.caret) }, shift),
            TextKey::Right => self.go(if leave { sel.end } else { g.next(self.caret, n) }, shift),
            TextKey::Home | TextKey::End => {
                let line = g.line(self.caret);
                let mut same = (0..=n).filter(|&r| g.valid(r) && g.line(r) == line);
                if let Some(to) = if key == TextKey::Home { same.next() } else { same.last() } { self.go(to, shift); }
            }
            TextKey::Up | TextKey::Down => {
                let Some(c) = g.get(self.caret) else { return false };
                let goal = self.goal.unwrap_or(c.along);
                let line = if key == TextKey::Up { c.line.checked_sub(1) } else { Some(c.line + 1) };
                // `take` : le texte a pu raccourcir depuis la mise en page (plusieurs touches dans la meme image)
                let found = line.and_then(|l| g.0.iter().take(n + 1).enumerate().filter_map(|(r, c)| c.filter(|c| c.line == l).map(|c| (r, (c.along - goal).abs())))
                    .min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0));
                self.go(found.unwrap_or(if key == TextKey::Up { 0 } else { n }), shift);
                self.goal = Some(goal);
            }
        }
        false
    }

    /// Le texte est passe de `old` a `new` (annuler, retablir) : le curseur va a la fin de la partie changee ; un texte identique
    /// (mise en forme seule) garde la selection.
    pub fn follow_change(&mut self, old: &str, new: &str) {
        let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
        if a == b { self.clamp(b.len()); self.goal = None; return; }
        let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
        self.go(b.len() - suf, false);
    }
}
