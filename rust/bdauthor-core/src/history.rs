//! Historique annuler / refaire, commun a l'editeur de menus et a l'editeur de jaquette.

/// Historique d'un document. `observe` est appele a chaque image : il detecte tout changement et l'enregistre ; les changements
/// rapproches (fleches du clavier, saisie de texte...) forment une seule etape.
#[derive(Debug, Clone, Default)]
pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
    last: T,
    /// heure (ms) du dernier changement ; `None` : le prochain commence une nouvelle etape
    last_ms: Option<u64>,
}

impl<T: Clone + PartialEq> History<T> {
    pub const LIMIT: usize = 200;
    pub const MERGE_MS: u64 = 600;

    pub fn new(cur: &T) -> Self { History { undo: vec![], redo: vec![], last: cur.clone(), last_ms: None } }

    /// Repart de `cur` avec un historique vide (ouverture de projet, deplacement ou suppression de video...).
    pub fn reset(&mut self, cur: &T) { *self = Self::new(cur); }

    /// A appeler a chaque image avec l'etat courant et l'heure (ms) ; pas pendant un glissement, s'il ne doit former qu'une etape.
    pub fn observe(&mut self, cur: &T, now_ms: u64) {
        if *cur == self.last { return; }
        let merge = self.last_ms.is_some_and(|t| now_ms.saturating_sub(t) < Self::MERGE_MS);
        let prev = std::mem::replace(&mut self.last, cur.clone());
        if !merge {
            self.undo.push(prev);
            if self.undo.len() > Self::LIMIT { self.undo.remove(0); }
        }
        self.redo.clear();
        self.last_ms = Some(now_ms);
    }

    /// Annule la derniere etape ; `cur` doit avoir ete observe juste avant.
    pub fn undo(&mut self, cur: &mut T) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(cur, prev));
        self.arrived(cur)
    }

    pub fn redo(&mut self, cur: &mut T) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(cur, next));
        self.arrived(cur)
    }

    fn arrived(&mut self, cur: &T) -> bool {
        self.last = cur.clone();
        self.last_ms = None;
        true
    }

    /// La prochaine modification commence une nouvelle etape, meme si elle suit de pres la precedente.
    pub fn checkpoint(&mut self) { self.last_ms = None; }

    /// Applique `f` a tous les etats gardes (chemins reecrits...) : annuler et refaire restent possibles.
    pub fn for_each(&mut self, f: &dyn Fn(&mut T)) {
        self.undo.iter_mut().chain(&mut self.redo).for_each(f);
        f(&mut self.last);
    }

    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }
}
