//! Gestes de l'editeur de jaquette et d'etiquette, sans interface : element sous le pointeur, deplacement, redimensionnement,
//! rotation, extremites d'une ligne, rectangle de selection, copies et suppression. Tout est en mm depuis le coin haut gauche de la
//! feuille rognee ; l'interface convertit les points de l'ecran et ses distances de saisie.
use crate::arrange::Edges;
use crate::cover::{handle_edges, layer_state, layers_or_default, snap_rect, CoverItem, CoverKind, CoverLayer, SheetDoc};
use crate::rotate::{self, Rect};
use crate::trf;

/// Taille minimale (mm) d'un element redimensionne a la souris.
pub const MIN_MM: f64 = 2.0;

type Pt = (f64, f64);
/// Lignes d'aimantation trouvees : abscisse et ordonnee.
pub type Snapped = (Option<f64>, Option<f64>);

/// Arrondi au centieme de mm : l'enregistrement fait de meme.
fn r2(v: f64) -> f64 { (v * 100.0).round() / 100.0 }

fn frame(it: &CoverItem) -> Rect { (it.x, it.y, it.w, it.h) }

/// Angle effectif d'un element (0 pour une ligne, qui ne tourne pas).
pub fn item_angle(it: &CoverItem) -> f64 { if it.line_ends().is_some() { 0.0 } else { rotate::norm(it.rot) } }

/// Rectangle qui englobe l'element une fois tourne.
pub fn item_bbox(it: &CoverItem) -> Rect { rotate::bbox(frame(it), item_angle(it)) }

/// Element dont le calque n'est ni masque ni verrouille.
pub fn usable(layers: &[CoverLayer], it: &CoverItem) -> bool { layer_state(layers, it.layer) == (true, false) }

/// Distance du point `p` au segment [a, b].
pub(crate) fn seg_dist(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dy * t)
}

/// Element utilisable au premier plan sous le point `p` ; une ligne se saisit a moins de `line_tol` mm (ou dans son epaisseur).
pub fn hit(items: &[CoverItem], layers: &[CoverLayer], p: Pt, line_tol: f64) -> Option<usize> {
    (0..items.len()).filter(|&i| {
        let it = &items[i];
        usable(layers, it) && match it.line_ends() {
            Some((a, b)) => {
                let half = match &it.kind { CoverKind::Shape { stroke_mm, .. } => *stroke_mm / 2.0, _ => 0.0 };
                seg_dist(p, a, b) <= half.max(line_tol)
            }
            None => rotate::contains(frame(it), it.rot, p, 0.0),
        }
    }).max_by_key(|&i| (items[i].layer, i))
}

/// Rectangle de selection entre `a` et `b` : ajoute a `base` les elements utilisables qu'il touche.
pub fn marquee(items: &[CoverItem], layers: &[CoverLayer], a: Pt, b: Pt, base: Vec<usize>) -> Vec<usize> {
    let (x0, x1, y0, y1) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
    let mut v = base;
    for (j, it) in items.iter().enumerate() {
        let (bx, by, bw, bh) = item_bbox(it);
        if usable(layers, it) && bx < x1 && bx + bw > x0 && by < y1 && by + bh > y0 && !v.contains(&j) { v.push(j); }
    }
    v
}

/// Glissement a la souris en cours : `handle` 0 = deplacer, 1..4 = coins haut gauche, haut droit, bas gauche, bas droit, 5 et 6 =
/// bouts d'une ligne, 7..10 = bords gauche, droit, haut, bas (un seul axe), 11 = rotation. Les coins et les bords sont ceux du cadre
/// a plat de l'element (tournes avec lui).
#[derive(Debug, Clone, PartialEq)]
pub struct SheetDrag {
    pub item: usize,
    pub handle: u8,
    orig: Rect,
    /// angle de l'element au debut du glissement
    rot0: f64,
    start: Pt,
    /// deplacement d'un groupe : tous les elements deplaces avec leur rectangle d'origine
    group: Vec<(usize, Rect)>,
    /// ligne : extremite qui reste fixe pendant qu'on deplace l'autre (poignees 5 et 6)
    fixed: Pt,
}

/// Aides pendant un glissement et touches tenues.
#[derive(Debug, Clone, Copy, Default)]
pub struct Assist {
    /// aimantation aux reperes de la feuille et aux autres elements : distance maximale (mm)
    pub guides: Option<f64>,
    /// pas de la grille (mm)
    pub grid: Option<f64>,
    /// proportions gardees, ou angles par pas (15 degres pour un element, 45 pour une ligne)
    pub shift: bool,
    /// ni aimantation ni grille
    pub alt: bool,
}

impl Assist {
    fn guides(&self) -> Option<f64> { self.guides.filter(|_| !self.alt) }
    fn grid(&self) -> Option<f64> { self.grid.filter(|_| !self.alt).map(|g| g.max(0.1)) }
}

impl SheetDrag {
    /// Debut du glissement de l'element `item` par `handle`, au point `start`. Un deplacement emmene les elements utilisables de
    /// `selection`.
    pub fn new(items: &[CoverItem], layers: &[CoverLayer], selection: &[usize], item: usize, handle: u8, start: Pt) -> SheetDrag {
        let it = &items[item];
        let group = if handle != 0 { Vec::new() } else {
            selection.iter().filter(|&&j| j < items.len() && usable(layers, &items[j])).map(|&j| (j, frame(&items[j]))).collect()
        };
        let fixed = it.line_ends().map_or((0.0, 0.0), |(a, b)| if handle == 5 { b } else { a });
        SheetDrag { item, handle, orig: frame(it), rot0: it.rot, start, group, fixed }
    }

    /// Le pointeur est en `p` : la position est toujours calculee depuis le point de depart, sans derive. Rend vrai si le document a
    /// change, et les lignes d'aimantation trouvees.
    pub fn update(&self, doc: &mut dyn SheetDoc, p: Pt, aid: &Assist) -> (bool, Snapped) {
        if self.item >= doc.items().len() { return (false, (None, None)); }
        match self.handle {
            11 => (self.turn(doc, p, aid), (None, None)),
            5 | 6 => self.stretch_line(doc, p, aid),
            _ => self.move_or_resize(doc, p, aid),
        }
    }

    fn turn(&self, doc: &mut dyn SheetDoc, p: Pt, aid: &Assist) -> bool {
        let a = rotate::turned(self.rot0, rotate::center(self.orig), self.start, p, aid.shift, aid.alt);
        let it = &mut doc.items_mut()[self.item];
        let changed = it.rot != a;
        it.rot = a;
        changed
    }

    /// Reperes de la feuille, bords et centres des autres elements visibles.
    fn lines(&self, doc: &dyn SheetDoc) -> (Vec<f64>, Vec<f64>) {
        let (mut xs, mut ys) = doc.snap_lines();
        for (j, it) in doc.items().iter().enumerate() {
            if j == self.item || self.group.iter().any(|g| g.0 == j) || !layer_state(doc.layers(), it.layer).0 { continue; }
            let (bx, by, bw, bh) = item_bbox(it);
            xs.extend([bx, bx + bw / 2.0, bx + bw]);
            ys.extend([by, by + bh / 2.0, by + bh]);
        }
        (xs, ys)
    }

    fn move_or_resize(&self, doc: &mut dyn SheetDoc, p: Pt, aid: &Assist) -> (bool, Snapped) {
        let handle = self.handle;
        // element tourne : le glissement d'une poignee est mesure dans les axes de l'element
        let tilted = rotate::is_rotated(self.rot0) && handle != 0;
        let d = rotate::to_local_vec((p.0 - self.start.0, p.1 - self.start.1), if tilted { self.rot0 } else { 0.0 });
        let proportional = (1..=4).contains(&handle) && aid.shift && self.orig.2 > 0.0 && self.orig.3 > 0.0;
        let mut f = resized(self.orig, handle, d, proportional);
        let mut snapped = (None, None);
        if tilted {
            // le cadre calcule dans les axes de l'element est replace (le cote oppose reste fixe), sans aimantation
            f = rotate::place_local(self.orig, self.rot0, f);
        } else {
            // element tourne deplace : c'est son rectangle englobant qui s'aimante et suit la grille
            let spin = if handle == 0 { self.rot0 } else { 0.0 };
            let bb0 = rotate::bbox(f, spin);
            let mut bb = bb0;
            if !proportional {
                if let Some(thr) = aid.guides() {
                    let (xs, ys) = self.lines(doc);
                    let (b, gx, gy) = snap_rect(handle, bb, &xs, &ys, thr);
                    (bb, snapped) = (b, (gx, gy));
                }
                if let Some(step) = aid.grid() { bb = on_grid(bb, handle, step, snapped); }
            }
            // le cadre suit le decalage de son rectangle englobant
            f = if rotate::is_rotated(spin) { (f.0 + bb.0 - bb0.0, f.1 + bb.1 - bb0.1, f.2, f.3) } else { bb };
        }
        let f = (r2(f.0), r2(f.1), r2(f.2), r2(f.3));
        let items = doc.items_mut();
        if frame(&items[self.item]) == f { return (false, snapped); }
        let (dx, dy) = (f.0 - self.orig.0, f.1 - self.orig.1);
        for (j, o) in &self.group {
            if let Some(it) = items.get_mut(*j) { (it.x, it.y) = (r2(o.0 + dx), r2(o.1 + dy)); }
        }
        let it = &mut items[self.item];
        (it.x, it.y, it.w, it.h) = f;
        (true, snapped)
    }

    /// Extremite d'une ligne : libre, aimantee ou, avec Maj, par pas de 45 degres autour de l'autre extremite.
    fn stretch_line(&self, doc: &mut dyn SheetDoc, p: Pt, aid: &Assist) -> (bool, Snapped) {
        let (mut x, mut y) = p;
        let (fx, fy) = self.fixed;
        let mut snapped = (None, None);
        if aid.shift {
            let (dx, dy) = (x - fx, y - fy);
            let step = std::f64::consts::FRAC_PI_4;
            let (ang, len) = ((dy.atan2(dx) / step).round() * step, dx.hypot(dy));
            (x, y) = (fx + len * ang.cos(), fy + len * ang.sin());
        } else {
            if let Some(thr) = aid.guides() {
                let (mut xs, mut ys) = self.lines(doc);
                // l'autre extremite compte aussi : lignes parfaitement horizontales ou verticales
                xs.push(fx);
                ys.push(fy);
                let near = |v: f64, l: &[f64]| l.iter().copied().filter(|g| (g - v).abs() <= thr).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()));
                snapped = (near(x, &xs), near(y, &ys));
                (x, y) = (snapped.0.unwrap_or(x), snapped.1.unwrap_or(y));
            }
            if let Some(step) = aid.grid() {
                if snapped.0.is_none() { x = (x / step).round() * step; }
                if snapped.1.is_none() { y = (y / step).round() * step; }
            }
        }
        let it = &mut doc.items_mut()[self.item];
        let before = it.line_ends();
        it.move_line_end(self.handle == 5, self.fixed, (x, y));
        (it.line_ends() != before, snapped)
    }
}

/// Cadre `o` dont la poignee `handle` a parcouru `d` : le bord ou le coin oppose reste fixe, la taille ne descend pas sous `MIN_MM`.
/// `proportional` (coins) : les proportions d'origine sont gardees.
pub fn resized(o: Rect, handle: u8, d: Pt, proportional: bool) -> Rect {
    let (x, y, w, h) = o;
    let (ex, ey) = handle_edges(handle);
    if ex == Edges::Both { return (x + d.0, y + d.1, w, h); }
    let size = |e: Edges, len: f64, d: f64| match e { Edges::Near => (len - d).max(MIN_MM), Edges::Far => (len + d).max(MIN_MM), _ => len };
    let (mut nw, mut nh) = (size(ex, w, d.0), size(ey, h, d.1));
    if proportional {
        let s = (nw / w).max(nh / h).max(MIN_MM / w).max(MIN_MM / h);
        (nw, nh) = (w * s, h * s);
    }
    (if ex == Edges::Near { x + w - nw } else { x }, if ey == Edges::Near { y + h - nh } else { y }, nw, nh)
}

/// Aligne sur la grille de pas `step` les bords que `handle` deplace, sauf sur un axe deja aimante a un repere.
fn on_grid((x, y, w, h): Rect, handle: u8, step: f64, snapped: Snapped) -> Rect {
    let g = |v: f64| (v / step).round() * step;
    let axis = |e: Edges, pos: f64, len: f64| match e {
        Edges::Both => (g(pos), len),
        Edges::Near => (g(pos), (pos + len - g(pos)).max(MIN_MM)),
        Edges::Far => (pos, (g(pos + len) - pos).max(MIN_MM)),
        Edges::None => (pos, len),
    };
    let (ex, ey) = handle_edges(handle);
    let (x, w) = if snapped.0.is_none() { axis(ex, x, w) } else { (x, w) };
    let (y, h) = if snapped.1.is_none() { axis(ey, y, h) } else { (y, h) };
    (x, y, w, h)
}

/// Decale de (dx, dy) les elements de `selection` dont le calque n'est pas verrouille. Rend vrai s'il y en a.
pub fn nudge(doc: &mut dyn SheetDoc, selection: &[usize], (dx, dy): Pt) -> bool {
    let layers = doc.layers().clone();
    let mut changed = false;
    for &i in selection {
        let Some(it) = doc.items_mut().get_mut(i).filter(|it| !layer_state(&layers, it.layer).1) else { continue };
        (it.x, it.y) = (r2(it.x + dx), r2(it.y + dy));
        changed = true;
    }
    changed
}

/// Ajoute au document des copies de `items`, decalees de `offset` mm, au premier plan de leur calque. Rend leurs indices.
pub fn add_copies(doc: &mut dyn SheetDoc, items: &[CoverItem], offset: f64) -> Vec<usize> {
    let top = layers_or_default(doc.layers()).len() - 1;
    let first = doc.items().len();
    for it in items {
        let mut c = it.clone();
        (c.x, c.y, c.layer) = (c.x + offset, c.y + offset, c.layer.min(top));
        if !c.name.is_empty() { c.name = unique_copy_name(&c.name, doc.items()); }
        doc.items_mut().push(c);
    }
    (first..doc.items().len()).collect()
}

/// « Nom (copie) », puis « Nom (copie 2) », « Nom (copie 3) »… : premier nom libre parmi les elements.
pub fn unique_copy_name(name: &str, items: &[CoverItem]) -> String {
    let base = match name.rfind(" (copie").or_else(|| name.rfind(" (copy")) { Some(k) if name.ends_with(')') => &name[..k], _ => name };
    let taken = |n: &str| items.iter().any(|it| it.name == n);
    let first = trf!("{} (copy)", base);
    if !taken(&first) { return first; }
    (2..).map(|k| trf!("{} (copy {})", base, k)).find(|n| !taken(n)).unwrap_or(first)
}

/// Mot (lettres et chiffres) autour de la position `r` du texte : (debut, fin) en rangs de caracteres.
pub fn word_around(text: &str, r: usize) -> (usize, usize) {
    let c: Vec<char> = text.chars().collect();
    let is_w = |i: usize| c.get(i).is_some_and(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '\'');
    let (mut a, mut b) = (r.min(c.len()), r.min(c.len()));
    if !is_w(a) && a > 0 && is_w(a - 1) { a -= 1; b = a; }
    while a > 0 && is_w(a - 1) { a -= 1; }
    while is_w(b) { b += 1; }
    (a, b)
}
