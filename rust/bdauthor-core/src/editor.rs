//! Logique de l'editeur de mise en page, independante de l'interface : liste des pages, selection a la souris,
//! deplacement et redimensionnement avec aimantation, reprise d'un decor sur d'autres pages.
use crate::trf;
use crate::design::{Designs, Item, Kind, Layer, NavAction, PageDesign, Popup, Target, PLANE};
use crate::model::ProjectModel;
use std::collections::HashMap;

/// Une page du menu : son rang (0-based) dans la liste des pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageRef(pub usize);

/// Menu edite : le menu principal, le modele commun du menu pop-up, ou le pop-up personnalise d'une video (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MenuId {
    #[default]
    Main,
    Popup,
    PopupOf(usize),
}

impl MenuId {
    pub fn is_popup(self) -> bool { self != MenuId::Main }
    /// Le pop-up personnalise existe-t-il encore ? (toujours vrai pour les deux autres)
    pub fn exists(self, d: &Designs) -> bool { match self { MenuId::PopupOf(v) => d.popup_custom.contains_key(&v), _ => true } }
}

/// Reglages et pages du pop-up `menu`, s'il existe.
pub fn popup_mut(d: &mut Designs, menu: MenuId) -> Option<&mut Popup> {
    match menu { MenuId::Main => None, MenuId::Popup => d.popup.as_mut(), MenuId::PopupOf(v) => d.popup_custom.get_mut(&v) }
}

/// Donne a la video `v` son propre menu pop-up : copie du modele commun, ou page de depart s'il n'y en a pas. Sans effet s'il
/// existe deja. Les deux menus sont ensuite independants.
pub fn customize_popup(d: &mut Designs, v: usize) {
    if d.popup_custom.contains_key(&v) { return; }
    let mut p = d.popup.clone().unwrap_or_default();
    p.excluded.clear();
    if p.pages.is_empty() { p.pages.push(starter_popup_page()); }
    d.popup_custom.insert(v, p);
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageInfo {
    pub r: PageRef,
    /// rang de la page (0-based) et nombre de pages du menu (ou du menu pop-up)
    pub page: usize,
    pub pages: usize,
    /// menu dont c'est une page
    pub menu: MenuId,
}

/// Pages d'un menu.
pub fn page_set(d: &Designs, menu: MenuId) -> &[PageDesign] {
    match menu {
        MenuId::Main => &d.free,
        MenuId::Popup => d.popup.as_ref().map_or(&[], |p| p.pages.as_slice()),
        MenuId::PopupOf(v) => d.popup_custom.get(&v).map_or(&[], |p| p.pages.as_slice()),
    }
}

/// Pages d'un menu, a modifier (un menu pop-up est cree au besoin).
pub fn page_set_mut(d: &mut Designs, menu: MenuId) -> &mut Vec<PageDesign> {
    match menu {
        MenuId::Main => &mut d.free,
        MenuId::Popup => &mut d.popup.get_or_insert_with(Default::default).pages,
        MenuId::PopupOf(v) => &mut d.popup_custom.entry(v).or_default().pages,
    }
}

/// Applique `f` aux pages du menu principal, ou a celles du menu pop-up presentees comme des pages de menu (`free`) : les
/// fonctions qui renumerotent les destinations (suppression, deplacement, transfert) servent ainsi aux deux. Dans le pop-up,
/// une destination de page vise une page du pop-up ; la page d'accueil n'est pas concernee.
pub fn with_page_set<R>(d: &mut Designs, menu: MenuId, f: impl FnOnce(&mut Designs) -> R) -> R {
    if !menu.is_popup() { return f(d); }
    let mut tmp = Designs { free: std::mem::take(page_set_mut(d, menu)), style: d.style.clone(), ..Default::default() };
    let r = f(&mut tmp);
    *page_set_mut(d, menu) = tmp.free;
    r
}

impl PageInfo {
    pub fn design<'a>(&self, d: &'a Designs) -> Option<&'a PageDesign> { page_set(d, self.menu).get(self.page) }
    pub fn design_mut<'a>(&self, d: &'a mut Designs) -> Option<&'a mut PageDesign> {
        if self.menu.is_popup() && popup_mut(d, self.menu).is_none() { return None; }
        page_set_mut(d, self.menu).get_mut(self.page)
    }
    pub fn set_design(&self, d: &mut Designs, design: PageDesign) {
        if let Some(x) = self.design_mut(d) { *x = design; }
    }
    /// Supprime la page (les destinations qui y menaient perdent leur cible, les suivantes sont renumerotees).
    pub fn remove_design(&self, d: &mut Designs) {
        let page = self.page;
        with_page_set(d, self.menu, |d| if page < d.free.len() { d.free.remove(page); d.page_removed(page); });
    }
    /// Texte du selecteur de pages.
    pub fn label(&self, m: &ProjectModel) -> String {
        let name = page_set(&m.designs, self.menu).get(self.page).map(|d| d.name.clone()).unwrap_or_default();
        if name.is_empty() { format!("Page {}", self.page + 1) } else { format!("{}. {name}", self.page + 1) }
    }
}

pub fn video_title(m: &ProjectModel, i: usize) -> String {
    let v = &m.videos[i];
    if !v.title.is_empty() { return v.title.clone(); }
    std::path::Path::new(&v.file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Pages du menu, dans l'ordre.
pub fn list_pages(m: &ProjectModel) -> Vec<PageInfo> {
    let np = m.designs.free.len();
    (0..np).map(|k| PageInfo { r: PageRef(k), page: k, pages: np, menu: MenuId::Main }).collect()
}

/// Pages du menu `menu`, dans l'ordre.
pub fn list_menu_pages(m: &ProjectModel, menu: MenuId) -> Vec<PageInfo> {
    let np = page_set(&m.designs, menu).len();
    (0..np).map(|k| PageInfo { r: PageRef(k), page: k, pages: np, menu }).collect()
}

// ------------------------------------------------------------------ souris
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Handle { Body, TopLeft, TopRight, BottomLeft, BottomRight, Left, Right, Top, Bottom, Rotate }

impl Handle {
    /// Bords que la poignee deplace : (gauche, droite, haut, bas).
    fn edges(self) -> (bool, bool, bool, bool) {
        use Handle::*;
        (matches!(self, TopLeft | BottomLeft | Left), matches!(self, TopRight | BottomRight | Right), matches!(self, TopLeft | TopRight | Top), matches!(self, BottomLeft | BottomRight | Bottom))
    }
    /// Poignee d'un cote (redimensionnement dans un seul sens).
    pub fn is_side(self) -> bool { matches!(self, Handle::Left | Handle::Right | Handle::Top | Handle::Bottom) }
}

/// Distance (en rayons de saisie `r`) entre le haut du cadre et la poignee de rotation, placee au-dessus du milieu du bord haut.
pub const ROTATE_HANDLE_GAP: f32 = 2.2;

/// Un element peut-il tourner ? (pas une ligne : ses extremites suffisent)
pub fn can_rotate(it: &Item) -> bool { line_ends(it).is_none() }

/// Position (plan) de la poignee de rotation de l'element, `r` etant le rayon de saisie des poignees : au-dessus du milieu du
/// bord haut (dans le sens de l'element), ou sous le bord bas si elle sortirait de l'ecran.
pub fn rotate_handle(it: &Item, r: f32) -> (f32, f32) {
    let f = (it.x as f64, it.y as f64, it.w as f64, it.h as f64);
    let gap = (ROTATE_HANDLE_GAP * r) as f64;
    let c = crate::rotate::center(f);
    let at = |y: f64| crate::rotate::rotate_pt((c.0, y), c, it.angle());
    let p = at(f.1 - gap);
    let inside = |p: (f64, f64)| p.0 >= 0.0 && p.1 >= 0.0 && p.0 <= PLANE.0 as f64 && p.1 <= PLANE.1 as f64;
    let p = if inside(p) { p } else { let q = at(f.1 + f.3 + gap); if inside(q) { q } else { p } };
    (p.0 as f32, p.1 as f32)
}

/// Pied de la poignee de rotation : milieu du bord (haut ou bas) le plus proche d'elle, en unites du plan.
pub fn rotate_handle_base(it: &Item, r: f32) -> (f32, f32) {
    let h = rotate_handle(it, r);
    let (a, b) = (item_point(it, 0.5, 0.0), item_point(it, 0.5, 1.0));
    if (h.0 - a.0).hypot(h.1 - a.1) <= (h.0 - b.0).hypot(h.1 - b.1) { a } else { b }
}

/// Coins du cadre tourne de l'element (haut gauche, haut droit, bas droit, bas gauche), en unites du plan.
pub fn item_corners(it: &Item) -> [(f32, f32); 4] {
    crate::rotate::corners((it.x as f64, it.y as f64, it.w as f64, it.h as f64), it.angle()).map(|(x, y)| (x as f32, y as f32))
}

/// Point (u, v) du cadre a plat (fractions 0..1) une fois l'element tourne, en unites du plan.
pub fn item_point(it: &Item, u: f32, v: f32) -> (f32, f32) {
    let p = crate::rotate::frame_point((it.x as f64, it.y as f64, it.w as f64, it.h as f64), it.angle(), u as f64, v as f64);
    (p.0 as f32, p.1 as f32)
}

/// Le point (x, y) du plan dans le repere a plat de l'element (identique s'il n'est pas tourne).
fn local_pt(it: &Item, x: f32, y: f32) -> (f32, f32) {
    if !it.is_rotated() { return (x, y); }
    let p = crate::rotate::to_local((x as f64, y as f64), (it.x as f64, it.y as f64, it.w as f64, it.h as f64), it.angle());
    (p.0 as f32, p.1 as f32)
}

/// Rectangle d'un element tourne apres un glissement de (dx, dy) unites du plan sur la poignee `handle` depuis `orig` :
/// deplacement (son rectangle englobant reste dans l'ecran, aimante sur la grille `grid`), ou redimensionnement dans les axes de
/// l'element, le bord ou le coin oppose restant fixe a l'ecran (`ratio` : coin en gardant les proportions). Taille minimale `min`.
pub fn dragged_rotated(orig: &Item, handle: Handle, dx: f32, dy: f32, grid: i32, min: i32, ratio: bool) -> (i32, i32, i32, i32) {
    let (ox, oy, ow, oh) = (orig.x, orig.y, orig.w, orig.h);
    if handle == Handle::Body {
        let (bx, by, bw, bh) = orig.bbox();
        let nx = snap(bx as f32 + dx, grid).clamp(0.min(PLANE.0 - bw), (PLANE.0 - bw).max(0));
        let ny = snap(by as f32 + dy, grid).clamp(0.min(PLANE.1 - bh), (PLANE.1 - bh).max(0));
        return (ox + nx - bx, oy + ny - by, ow, oh);
    }
    if handle == Handle::Rotate { return (ox, oy, ow, oh); }
    let (ldx, ldy) = crate::rotate::to_local_vec((dx as f64, dy as f64), orig.angle());
    let (ml, mr, mt, mb) = handle.edges();
    let (mut l, mut t, mut r, mut b) = (ox as f64, oy as f64, (ox + ow) as f64, (oy + oh) as f64);
    let m = min as f64;
    if ml { l = (l + ldx).min(r - m); }
    if mr { r = (r + ldx).max(l + m); }
    if mt { t = (t + ldy).min(b - m); }
    if mb { b = (b + ldy).max(t + m); }
    if ratio && !handle.is_side() && ow > 0 && oh > 0 {
        let s = ((r - l) / ow as f64).max((b - t) / oh as f64).max(m / ow as f64).max(m / oh as f64);
        let (nw, nh) = (ow as f64 * s, oh as f64 * s);
        if ml { l = r - nw } else { r = l + nw }
        if mt { t = b - nh } else { b = t + nh }
    }
    let f = (ox as f64, oy as f64, ow as f64, oh as f64);
    let p = crate::rotate::place_local(f, orig.angle(), (l, t, r - l, b - t));
    (p.0.round() as i32, p.1.round() as i32, p.2.round() as i32, p.3.round() as i32)
}

/// Decale l'element pour que son rectangle englobant (cadre tourne) reste dans l'ecran ; rend vrai s'il a bouge.
pub fn keep_in_plane(it: &mut Item) -> bool {
    let (bx, by, bw, bh) = it.bbox();
    let nx = bx.clamp(0.min(PLANE.0 - bw), (PLANE.0 - bw).max(0));
    let ny = by.clamp(0.min(PLANE.1 - bh), (PLANE.1 - bh).max(0));
    it.x += nx - bx;
    it.y += ny - by;
    (nx, ny) != (bx, by)
}

/// Bords (gauche, haut, droite, bas) sur lesquels sont placees les poignees d'un element : ceux de l'element, ramenes a au
/// moins `m` unites a l'interieur du plan, pour qu'un element plein ecran garde des poignees saisissables dans l'apercu.
pub fn handle_edges(it: &Item, m: f32) -> (f32, f32, f32, f32) {
    let (l, t, r, b) = (it.x as f32, it.y as f32, (it.x + it.w) as f32, (it.y + it.h) as f32);
    (l.max(m).min(r), t.max(m).min(b), r.min(PLANE.0 as f32 - m).max(l), b.min(PLANE.1 as f32 - m).max(t))
}

/// Element (et poignee) sous le point (x, y) du plan 1920x1080. Les poignees de l'element selectionne (angles, puis cotes) sont
/// prioritaires ; `r` = rayon de saisie des poignees en unites du plan.
pub fn hit_test(items: &[Item], x: f32, y: f32, selected: Option<usize>, r: f32) -> Option<(usize, Handle)> {
    hit_test_where(items, x, y, selected, r, &|_| true)
}

/// Comme `hit_test`, en ne considerant que les elements `usable` (calques visibles et non verrouilles).
pub fn hit_test_where(items: &[Item], x: f32, y: f32, selected: Option<usize>, r: f32, usable: &dyn Fn(usize) -> bool) -> Option<(usize, Handle)> {
    if let Some(s) = selected.filter(|&s| usable(s)).and_then(|s| items.get(s).map(|it| (s, it))) {
        let (i, it) = s;
        // ligne : seulement ses deux extremites, comme dans l'editeur de jaquette
        if let (Some((a, z)), Some((ha, hz))) = (line_ends(it), line_handles(it)) {
            for (p, h) in [(a, ha), (z, hz)] {
                if (x - p.0 as f32).abs() <= r && (y - p.1 as f32).abs() <= r { return Some((i, h)); }
            }
        } else {
        // poignee de rotation, au-dessus du milieu du bord haut (dans le sens de l'element)
        let (rx, ry) = rotate_handle(it, r);
        if (x - rx).hypot(y - ry) <= r { return Some((i, Handle::Rotate)); }
        // element tourne : poignees sur son cadre (sans les ramener dans l'ecran), test dans son repere
        let (l, t, rr, b) = if it.is_rotated() { (it.x as f32, it.y as f32, (it.x + it.w) as f32, (it.y + it.h) as f32) } else { handle_edges(it, r * 0.5) };
        let (x, y) = local_pt(it, x, y);
        for (hx, hy, h) in [(l, t, Handle::TopLeft), (rr, t, Handle::TopRight), (l, b, Handle::BottomLeft), (rr, b, Handle::BottomRight)] {
            if (x - hx).abs() <= r && (y - hy).abs() <= r { return Some((i, h)); }
        }
        // cotes : une bande de part et d'autre du bord, entre les angles
        let (in_y, in_x) = (y > t && y < b, x > l && x < rr);
        if in_y && (x - l).abs() <= r * 0.7 { return Some((i, Handle::Left)); }
        if in_y && (x - rr).abs() <= r * 0.7 { return Some((i, Handle::Right)); }
        if in_x && (y - t).abs() <= r * 0.7 { return Some((i, Handle::Top)); }
        if in_x && (y - b).abs() <= r * 0.7 { return Some((i, Handle::Bottom)); }
        }
    }
    // une ligne s'attrape pres de son trait ; un element tres fin reste attrapable : zone elargie a 12 unites au moins
    items.iter().enumerate().rev().find(|(i, it)| {
        if let (Some((a, z)), Kind::Shape { paint, .. }) = (line_ends(it), &it.kind) {
            return usable(*i) && seg_dist((x, y), a, z) <= (paint.stroke_px as f32 / 2.0 + 6.0).max(r * 0.7);
        }
        let (px, py) = (((12 - it.w).max(0) as f32) / 2.0, ((12 - it.h).max(0) as f32) / 2.0);
        let (x, y) = local_pt(it, x, y);
        usable(*i) && x >= it.x as f32 - px && x < (it.x + it.w) as f32 + px && y >= it.y as f32 - py && y < (it.y + it.h) as f32 + py
    }).map(|(i, _)| (i, Handle::Body))
}

/// Distance du point `p` au segment [a, z].
fn seg_dist(p: (f32, f32), a: (i32, i32), z: (i32, i32)) -> f32 {
    let (ax, ay, zx, zy) = (a.0 as f32, a.1 as f32, z.0 as f32, z.1 as f32);
    let (dx, dy) = (zx - ax, zy - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - ax) * dx + (p.1 - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - ax - t * dx).hypot(p.1 - ay - t * dy)
}

/// Extremites (debut, fin) d'une ligne, comme au rendu : le debut est en haut a gauche du cadre, ou en bas a gauche si elle est
/// retournee. `None` pour tout autre element.
pub fn line_ends(it: &Item) -> Option<((i32, i32), (i32, i32))> {
    let Kind::Shape { shape: crate::cover::ShapeKind::Line, paint } = &it.kind else { return None };
    Some(if paint.flip { ((it.x, it.y + it.h), (it.x + it.w, it.y)) } else { ((it.x, it.y), (it.x + it.w, it.y + it.h)) })
}

/// Poignees (coins du cadre) des deux extremites d'une ligne : (debut, fin).
pub fn line_handles(it: &Item) -> Option<(Handle, Handle)> {
    let Kind::Shape { shape: crate::cover::ShapeKind::Line, paint } = &it.kind else { return None };
    Some(if paint.flip { (Handle::BottomLeft, Handle::TopRight) } else { (Handle::TopLeft, Handle::BottomRight) })
}

/// Deplace d'une ligne l'extremite tenue par `handle` (voir `line_handles`) de (dx, dy) depuis `orig` ; l'autre reste fixe.
/// Les extremites peuvent se croiser : le cadre, le sens (`flip`) et les pointes de fleche suivent. `lines` : abscisses et
/// ordonnees d'aimantation avec leur seuil (celles de l'autre extremite s'y ajoutent : ligne horizontale ou verticale exacte) ;
/// `angle45` : direction par pas de 45 degres autour de l'extremite fixe. Rend la ligne et les lignes d'aimantation retenues.
pub fn move_line_end(orig: &Item, handle: Handle, dx: f32, dy: f32, grid: i32, lines: Option<(&[i32], &[i32], i32)>, angle45: bool) -> (Item, Option<i32>, Option<i32>) {
    let (Some((st, en)), Some((hs, he))) = (line_ends(orig), line_handles(orig)) else { return (orig.clone(), None, None) };
    if handle != hs && handle != he { return (orig.clone(), None, None); }
    let moving_start = handle == hs;
    let (mv, fixed) = if moving_start { (st, en) } else { (en, st) };
    let (mut tx, mut ty) = (mv.0 as f32 + dx, mv.1 as f32 + dy);
    let (mut gx, mut gy) = (None, None);
    let (nx, ny) = if angle45 {
        let (ddx, ddy) = (tx - fixed.0 as f32, ty - fixed.1 as f32);
        let step = std::f32::consts::FRAC_PI_4;
        let ang = (ddy.atan2(ddx) / step).round() * step;
        let len = ddx.hypot(ddy);
        tx = fixed.0 as f32 + len * ang.cos();
        ty = fixed.1 as f32 + len * ang.sin();
        (tx.round() as i32, ty.round() as i32)
    } else {
        let (mut nx, mut ny) = (snap(tx, grid), snap(ty, grid));
        if let Some((xs, ys, thr)) = lines {
            let near = |v: i32, l: &mut dyn Iterator<Item = i32>| l.filter(|g| (g - v).abs() <= thr).min_by_key(|g| (g - v).abs());
            if let Some(g) = near(tx.round() as i32, &mut xs.iter().copied().chain(std::iter::once(fixed.0))) { nx = g; gx = Some(g); }
            if let Some(g) = near(ty.round() as i32, &mut ys.iter().copied().chain(std::iter::once(fixed.1))) { ny = g; gy = Some(g); }
        }
        (nx, ny)
    };
    let (nx, ny) = (nx.clamp(0, PLANE.0), ny.clamp(0, PLANE.1));
    let mut it = orig.clone();
    it.x = nx.min(fixed.0);
    it.y = ny.min(fixed.1);
    it.w = (nx - fixed.0).abs();
    it.h = (ny - fixed.1).abs();
    if let Kind::Shape { paint, .. } = &mut it.kind {
        paint.flip = (nx - fixed.0) * (ny - fixed.1) < 0;
        // la pointe de fleche reste a son extremite : le debut est le bout le plus a gauche (a abscisse egale, le plus haut)
        let (fs, fe) = paint.arrow.flags();
        let (m, f) = if moving_start { (fs, fe) } else { (fe, fs) };
        let to_is_start = nx < fixed.0 || (nx == fixed.0 && ny <= fixed.1);
        paint.arrow = if to_is_start { crate::cover::LineArrow::from_flags(m, f) } else { crate::cover::LineArrow::from_flags(f, m) };
    }
    (it, gx, gy)
}

fn snap(v: f32, grid: i32) -> i32 { if grid > 1 { ((v / grid as f32).round() as i32) * grid } else { v.round() as i32 } }

/// Nouveau rectangle (x, y, w, h) apres un glissement de (dx, dy) unites du plan depuis `orig`. Taille minimale `min`.
/// Le deplacement garde l'element dans l'ecran ; `grid` > 1 aimante les bords sur une grille. Une poignee de cote ne change
/// qu'une dimension.
pub fn dragged_rect(orig: (i32, i32, i32, i32), handle: Handle, dx: f32, dy: f32, grid: i32, min: i32) -> (i32, i32, i32, i32) {
    let (ox, oy, ow, oh) = orig;
    if handle == Handle::Body {
        let x = snap(ox as f32 + dx, grid).clamp(0.min(PLANE.0 - ow), (PLANE.0 - ow).max(0));
        let y = snap(oy as f32 + dy, grid).clamp(0.min(PLANE.1 - oh), (PLANE.1 - oh).max(0));
        return (x, y, ow, oh);
    }
    let (ml, mr, mt, mb) = handle.edges();
    let (mut l, mut t, mut r, mut b) = (ox, oy, ox + ow, oy + oh);
    if ml { l = snap(ox as f32 + dx, grid).clamp(0, r - min); }
    if mr { r = snap((ox + ow) as f32 + dx, grid).clamp(l + min, PLANE.0); }
    if mt { t = snap(oy as f32 + dy, grid).clamp(0, b - min); }
    if mb { b = snap((oy + oh) as f32 + dy, grid).clamp(t + min, PLANE.1); }
    (l, t, r - l, b - t)
}

/// Comme `dragged_rect`, mais un coin garde les proportions d'origine (Maj) : le coin oppose reste fixe, l'echelle suit la
/// poignee (la plus grande des deux dimensions), bornee par la taille minimale et par le plan. Le deplacement et les cotes
/// sont inchanges.
pub fn dragged_rect_ratio(orig: (i32, i32, i32, i32), handle: Handle, dx: f32, dy: f32, grid: i32, min: i32) -> (i32, i32, i32, i32) {
    let (ox, oy, ow, oh) = orig;
    if handle == Handle::Body || handle.is_side() || ow <= 0 || oh <= 0 { return dragged_rect(orig, handle, dx, dy, grid, min); }
    let free = dragged_rect(orig, handle, dx, dy, grid, min);
    let left = matches!(handle, Handle::TopLeft | Handle::BottomLeft);
    let top = matches!(handle, Handle::TopLeft | Handle::TopRight);
    // place disponible depuis le coin fixe jusqu'au bord du plan
    let max_w = if left { ox + ow } else { PLANE.0 - ox } as f32;
    let max_h = if top { oy + oh } else { PLANE.1 - oy } as f32;
    let s_min = (min as f32 / ow as f32).max(min as f32 / oh as f32);
    let s_max = (max_w / ow as f32).min(max_h / oh as f32);
    let s = (free.2 as f32 / ow as f32).max(free.3 as f32 / oh as f32).max(s_min).min(s_max);
    let (w, h) = ((ow as f32 * s).round() as i32, (oh as f32 * s).round() as i32);
    let x = if left { ox + ow - w } else { ox };
    let y = if top { oy + oh - h } else { oy };
    (x, y, w, h)
}

/// Emplacement libre pour un groupe d'elements colles : rectangle `group` (x, y, l, h) deplace a la position la plus proche de
/// la sienne ou il ne recouvre aucun des rectangles `existing` (grille de pas `step`, dans le plan). `None` si le plan est trop
/// encombre ou si le groupe est plus grand que le plan.
pub fn free_spot(existing: &[(i32, i32, i32, i32)], group: (i32, i32, i32, i32), step: i32) -> Option<(i32, i32)> {
    let (gx, gy, gw, gh) = group;
    if gw > PLANE.0 || gh > PLANE.1 { return None; }
    let step = step.max(1);
    let hit = |x: i32, y: i32| existing.iter().any(|&(ex, ey, ew, eh)| ew > 0 && eh > 0 && x < ex + ew && ex < x + gw && y < ey + eh && ey < y + gh);
    // la position d'origine elle-meme (hors grille) si elle est libre
    if gx >= 0 && gy >= 0 && gx + gw <= PLANE.0 && gy + gh <= PLANE.1 && !hit(gx, gy) { return Some((gx, gy)); }
    let mut best: Option<(i64, i32, i32)> = None;
    let mut x = 0;
    while x <= PLANE.0 - gw {
        let mut y = 0;
        while y <= PLANE.1 - gh {
            let d = ((x - gx) as i64).pow(2) + ((y - gy) as i64).pow(2);
            if best.map_or(true, |(bd, _, _)| d < bd) && !hit(x, y) { best = Some((d, x, y)); }
            y += step;
        }
        x += step;
    }
    best.map(|(_, x, y)| (x, y))
}

/// Lignes d'aimantation : (abscisses, ordonnees) des bords et du centre de l'ecran et des elements `others`.
pub fn snap_lines<'a>(others: impl Iterator<Item = &'a Item>) -> (Vec<i32>, Vec<i32>) {
    let (mut xs, mut ys) = (vec![0, PLANE.0 / 2, PLANE.0], vec![0, PLANE.1 / 2, PLANE.1]);
    for it in others {
        // element tourne : bords et centre du rectangle qui l'englobe
        let (x, y, w, h) = it.bbox();
        xs.extend([x, x + w / 2, x + w]);
        ys.extend([y, y + h / 2, y + h]);
    }
    (xs, ys)
}

/// Aimante un rectangle (x, y, w, h) du plan sur les lignes `xs` / `ys` a moins de `thr` : en deplacement, ses bords et son
/// centre ; en redimensionnement, les seuls bords que la poignee deplace. Taille minimale `min`. Rend le rectangle et les lignes
/// (abscisse, ordonnee) sur lesquelles il s'est aimante.
pub fn snap_item_rect(handle: Handle, r: (i32, i32, i32, i32), xs: &[i32], ys: &[i32], thr: i32, min: i32) -> ((i32, i32, i32, i32), Option<i32>, Option<i32>) {
    let (mut x, mut y, mut w, mut h) = r;
    let best = |edges: &[i32], lines: &[i32]| -> Option<(i32, i32)> {
        let mut b: Option<(i32, i32)> = None;
        for &e in edges { for &l in lines { let d = l - e; if d.abs() <= thr && b.map_or(true, |(bd, _)| d.abs() < bd.abs()) { b = Some((d, l)); } } }
        b
    };
    let (ml, mr, mt, mb) = handle.edges();
    let body = handle == Handle::Body;
    let xe: Vec<i32> = if body { vec![x, x + w / 2, x + w] } else if ml { vec![x] } else if mr { vec![x + w] } else { vec![] };
    let ye: Vec<i32> = if body { vec![y, y + h / 2, y + h] } else if mt { vec![y] } else if mb { vec![y + h] } else { vec![] };
    let (mut gx, mut gy) = (None, None);
    if let Some((d, l)) = best(&xe, xs) {
        if body { x += d } else if ml { x += d; w -= d } else { w += d }
        gx = Some(l);
    }
    if let Some((d, l)) = best(&ye, ys) {
        if body { y += d } else if mt { y += d; h -= d } else { h += d }
        gy = Some(l);
    }
    if w < min || h < min { return (r, None, None); }
    ((x, y, w, h), gx, gy)
}

/// Applique un rectangle a un element ; pour une vignette, la hauteur du libelle est conservee.
pub fn set_rect(it: &mut Item, orig: &Item, rect: (i32, i32, i32, i32)) {
    it.x = rect.0; it.y = rect.1; it.w = rect.2; it.h = rect.3;
    if let (Kind::Slot { thumb_h, .. }, Kind::Slot { thumb_h: o, .. }) = (&mut it.kind, &orig.kind) {
        let label_h = (orig.h - o).max(0);
        *thumb_h = (rect.3 - label_h).clamp(8.min(rect.3), rect.3);
    }
}

/// Deplace un element d'un cran dans la liste (ordre de superposition), sans sortir de son calque ; retourne son nouvel indice.
/// `up` : vers l'arriere-plan (debut de liste).
pub fn move_in_list(d: &mut PageDesign, idx: usize, up: bool) -> usize {
    if idx >= d.items.len() { return idx; }
    let r = d.layer_range(d.layer_pos(idx));
    let to = if up { idx.checked_sub(1).filter(|t| *t >= r.start) } else { Some(idx + 1).filter(|t| *t < r.end) };
    match to { Some(t) => { d.items.swap(idx, t); t } None => idx }
}

/// Met l'element au premier plan de son calque (de la page, sans calques) ; retourne son nouvel indice.
pub fn to_front(d: &mut PageDesign, idx: usize) -> usize {
    if idx >= d.items.len() { return idx; }
    let end = d.layer_range(d.layer_pos(idx)).end;
    let it = d.items.remove(idx);
    d.items.insert(end - 1, it);
    end - 1
}

/// Met l'element a l'arriere-plan de son calque (de la page, sans calques) ; retourne son nouvel indice.
pub fn to_back(d: &mut PageDesign, idx: usize) -> usize {
    if idx >= d.items.len() { return idx; }
    let start = d.layer_range(d.layer_pos(idx)).start;
    let it = d.items.remove(idx);
    d.items.insert(start, it);
    start
}

// ------------------------------------------------------------------ calques de l'editeur
/// Ajoute un element au premier plan du calque `layer` (identifiant ; 0 : premier calque, ou fin de liste sans calques) ;
/// retourne son indice.
pub fn insert_item(d: &mut PageDesign, mut it: Item, layer: u32) -> usize {
    if d.layers.is_empty() {
        it.layer = 0;
        d.items.push(it);
        return d.items.len() - 1;
    }
    let pos = d.layers.iter().position(|l| l.id == layer).unwrap_or(0);
    it.layer = d.layers[pos].id;
    let end = d.layer_range(pos).end;
    d.items.insert(end, it);
    end
}

/// Ajoute un calque au premier plan et retourne son identifiant. Le premier calque cree recoit d'abord tous les elements existants
/// (« Calque 1 »).
pub fn add_layer(d: &mut PageDesign) -> u32 {
    if d.layers.is_empty() {
        d.layers.push(Layer { id: 1, name: "Calque 1".into(), ..Default::default() });
        for it in &mut d.items { it.layer = 1; }
    }
    let id = d.layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut k = d.layers.len() + 1;
    while d.layers.iter().any(|l| l.name == format!("Calque {k}")) { k += 1; }
    d.layers.push(Layer { id, name: format!("Calque {k}"), ..Default::default() });
    id
}

/// Supprime le calque `id`. Avec `keep_items`, ses elements rejoignent le calque juste derriere (ou devant s'il etait au fond) ;
/// sinon ils sont supprimes. Sans calque restant, la page revient a une liste simple.
pub fn remove_layer(d: &mut PageDesign, id: u32, keep_items: bool) {
    let Some(pos) = d.layers.iter().position(|l| l.id == id) else { return };
    if !keep_items { d.items.retain(|it| it.layer != id); }
    d.layers.remove(pos);
    if let Some(dest) = d.layers.get(pos.saturating_sub(1)).map(|l| l.id) {
        // derriere : ses elements passent au premier plan du calque de destination (ils gardent leur place a l'ecran)
        for it in &mut d.items { if it.layer == id { it.layer = dest; } }
    }
    d.normalize_layers();
}

/// Deplace le calque en position `from` pour qu'il soit en position `to` (positions de l'arriere-plan au premier plan) ;
/// ses elements suivent.
pub fn move_layer(d: &mut PageDesign, from: usize, to: usize) {
    if from >= d.layers.len() || from == to { return; }
    let l = d.layers.remove(from);
    d.layers.insert(to.min(d.layers.len()), l);
    d.normalize_layers();
}

/// Glisser-deposer : met l'element `from` dans le calque `layer` (identifiant, ignore sans calques) juste devant l'element qui
/// est en `before` dans la liste actuelle (`before` = indice ou s'inserer ; `items.len()` : fin). Retourne son nouvel indice.
pub fn move_item(d: &mut PageDesign, from: usize, before: usize, layer: u32) -> usize {
    if from >= d.items.len() { return from; }
    let mut it = d.items.remove(from);
    if !d.layers.is_empty() { it.layer = layer; }
    let at = if before > from { before - 1 } else { before }.min(d.items.len());
    d.items.insert(at, it);
    let place = d.normalize_layers();
    place[at]
}

/// Reprend sur `target` les textes, images et boutons de navigation de `src`, dans l'ordre de superposition de `src`
/// (les vignettes de `target` restent telles quelles, a la place des vignettes de `src`).
pub fn copy_decor(src: &PageDesign, target: PageDesign) -> PageDesign {
    let target_name = target.name.clone();
    let mut slots = target.items.into_iter().filter(|i| matches!(i.kind, Kind::Slot { .. }));
    let mut items = Vec::new();
    for it in &src.items {
        if matches!(it.kind, Kind::Slot { .. }) {
            if let Some(s) = slots.next() { items.push(s); }
        } else {
            items.push(it.clone());
        }
    }
    items.extend(slots);
    let mut d = PageDesign { items, layers: src.layers.clone(), bg: src.bg.clone(), name: target_name, anim_fps: src.anim_fps, idle: None };
    d.normalize_layers();
    d
}

/// Ajoute une page vierge a la fin du menu et retourne son indice (les autres pages ne changent pas).
pub fn add_free_page(m: &mut ProjectModel) -> usize {
    add_page_in(m, MenuId::Main)
}

/// Page de depart du menu pop-up : bandeau translucide en bas de l'ecran, titre « Chapitres », vignettes des chapitres 1 a 4 de
/// la video en cours et bouton « Fermer ».
pub fn starter_popup_page() -> PageDesign {
    use crate::design::Align;
    let mut band = Item::shape(crate::cover::ShapeKind::Rect, 0, 700, 1920, 380);
    if let Kind::Shape { paint, .. } = &mut band.kind { paint.fill = Some([0, 0, 0]); paint.stroke = None; paint.opacity = 70; }
    let mut title = Item::text(crate::i18n::tr("Chapters"), 120, 720, 400, 64, 44);
    if let Kind::Text { align, .. } = &mut title.kind { *align = Align::Left; }
    let mut items = vec![band, title];
    for k in 0..4 {
        let mut s = Item::video_slot(120 + 320 * k, 800, 280, 220, 160, 0, None, "");
        if let Kind::Slot { video, chapter, .. } = &mut s.kind { *video = None; *chapter = Some(k as u32 + 1); }
        items.push(s);
    }
    items.push(Item::nav(NavAction::Close, 1640, 870, 200, 80));
    PageDesign { name: crate::i18n::tr("Chapters").into(), items, ..Default::default() }
}

/// Ajoute une page vierge a la fin du menu `menu` ; retourne son rang.
pub fn add_page_in(m: &mut ProjectModel, menu: MenuId) -> usize {
    let pages = page_set_mut(&mut m.designs, menu);
    let k = pages.len();
    let mut d = PageDesign::blank_free(k);
    d.name = format!("Page {}", k + 1);
    pages.push(d);
    k
}

// ------------------------------------------------------------------ annuler / refaire
/// Historique des mises en page (annuler / refaire). `observe` est appele a chaque image : il detecte tout changement
/// et l'enregistre ; les changements rapproches (< `merge_ms`, par exemple des fleches du clavier ou une saisie de texte) forment une seule etape.
#[derive(Debug, Clone, Default)]
pub struct History {
    undo: Vec<Designs>,
    redo: Vec<Designs>,
    last: Designs,
    last_ms: u64,
}

impl History {
    const LIMIT: usize = 200;
    const MERGE_MS: u64 = 600;

    /// Repart de `cur` avec un historique vide (ouverture de projet, deplacement ou suppression de video...).
    pub fn reset(&mut self, cur: &Designs) {
        self.undo.clear();
        self.redo.clear();
        self.last = cur.clone();
        self.last_ms = 0;
    }
    /// A appeler a chaque image, sauf pendant un glissement (qui ne forme alors qu'une seule etape).
    pub fn observe(&mut self, cur: &Designs, now_ms: u64) {
        if *cur == self.last { return; }
        let merge = !self.undo.is_empty() && now_ms.saturating_sub(self.last_ms) < Self::MERGE_MS && self.redo.is_empty();
        if !merge {
            self.undo.push(self.last.clone());
            if self.undo.len() > Self::LIMIT { self.undo.remove(0); }
        }
        self.redo.clear();
        self.last = cur.clone();
        self.last_ms = now_ms;
    }
    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }
    /// Annule la derniere etape ; `cur` doit avoir ete observe juste avant.
    pub fn undo(&mut self, cur: &mut Designs) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(cur.clone());
        *cur = prev;
        self.last = cur.clone();
        self.last_ms = 0;
        true
    }
    pub fn redo(&mut self, cur: &mut Designs) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(cur.clone());
        *cur = next;
        self.last = cur.clone();
        self.last_ms = 0;
        true
    }
}

// ------------------------------------------------------------------ simulation de la telecommande
/// Effet de la validation d'un bouton dans la simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SimAction {
    /// Ouvre une page du menu.
    Go(Target),
    /// Lit une video depuis le debut.
    Play(usize),
    /// Lit une video depuis un instant (vignette de chapitre d'une page generique) : (video, secondes).
    PlayFrom(usize, f64),
    /// Lit toutes les videos a la suite (« Tout lire » du menu principal), puis revient a l'accueil.
    PlayAllVideos,
    /// Page precedente / suivante.
    Prev,
    Next,
}

/// Un bouton de la page tel qu'il sera sur le disque : element de la mise en page, cadre (plan 1920), effet, voisins.
#[derive(Debug, Clone, PartialEq)]
pub struct SimButton {
    pub item: usize,
    pub rect: (i32, i32, i32, i32),
    pub action: SimAction,
    /// Page affichee a la fin de la lecture lancee par ce bouton (vignettes des pages generiques).
    pub ret: crate::design::SlotReturn,
    /// Sous-titres regles par le bouton.
    pub sub: crate::design::SubChoice,
    /// indices (dans la liste des boutons) des voisins (haut, bas, gauche, droite)
    pub neighbors: (usize, usize, usize, usize),
}

/// Boutons d'une page dans l'ordre du disque (le premier est selectionne a l'ouverture), avec la meme regle de voisinage que le
/// constructeur.
pub fn sim_buttons(info: &PageInfo, design: &PageDesign, style: &crate::style::ButtonStyle, n_videos: usize) -> Vec<SimButton> {
    let mut out: Vec<SimButton> = Vec::new();
    for (idx, it) in design.items.iter().enumerate() {
        let mut ret = crate::design::SlotReturn::Origin;
        let action = match &it.kind {
            Kind::Slot { video, link, start, ret: r, .. } => {
                ret = *r;
                // vignette sans video valide : absente du disque
                match (video.filter(|v| *v < n_videos), link) {
                    (None, _) => None,
                    (Some(_), Some(t)) => Some(SimAction::Go(*t)),
                    (Some(v), None) => Some(match start { Some(t) => SimAction::PlayFrom(v, *t), None => SimAction::Play(v) }),
                }
            }
            Kind::Nav { action, target, .. } if crate::design::nav_applicable(*action, info.page, info.pages) => match action {
                NavAction::Prev => Some(SimAction::Prev),
                NavAction::Next => Some(SimAction::Next),
                NavAction::PlayAll => Some(SimAction::PlayAllVideos),
                NavAction::Goto => target.map(SimAction::Go),
                // boutons du menu pop-up : sans effet sur une page du menu principal (non generes)
                NavAction::Close | NavAction::MainMenu => None,
            },
            _ => it.link().map(SimAction::Go),
        };
        let Some(action) = action else { continue };
        let st = it.look.style.as_ref().unwrap_or(style);
        let (mx, my) = st.margins(it.w, it.h);
        // bouton tourne : comme sur le disque, le rectangle qui englobe ses images tournees (halo compris)
        let rect = crate::rotate::bbox_i((it.x - mx, it.y - my, it.w + 2 * mx, it.h + 2 * my), it.angle());
        out.push(SimButton { item: idx, rect, action, ret, sub: it.sub, neighbors: (0, 0, 0, 0) });
    }
    let rects: Vec<(i32, i32, i32, i32)> = out.iter().map(|b| b.rect).collect();
    for (b, n) in out.iter_mut().zip(crate::menu::auto_neighbors(&rects)) {
        b.neighbors = (n.0 as usize, n.1 as usize, n.2 as usize, n.3 as usize);
    }
    // voisins choisis a la main (meme regle que le disque : « aucun » = on reste sur place, lien perdu = automatique)
    let pos: std::collections::HashMap<u32, usize> = out.iter().enumerate().filter_map(|(k, b)| Some((design.items[b.item].id, k)).filter(|(id, _)| *id != 0)).collect();
    for k in 0..out.len() {
        let nav = design.items[out[k].item].nav;
        let mut v = [out[k].neighbors.0, out[k].neighbors.1, out[k].neighbors.2, out[k].neighbors.3];
        for (d, slot) in v.iter_mut().enumerate() {
            match nav.get(d) {
                crate::design::NavLink::Auto => {}
                crate::design::NavLink::Stay => *slot = k,
                crate::design::NavLink::Item(id) => if let Some(p) = pos.get(&id) { *slot = *p; },
            }
        }
        out[k].neighbors = (v[0], v[1], v[2], v[3]);
    }
    out
}

/// Page (dans `pages`, liste de `list_pages`) correspondant a une destination ; `None` si elle n'existe pas ou ne mene pas a une page.
pub fn page_of_target(pages: &[PageInfo], t: Target) -> Option<PageRef> {
    match t {
        Target::Main(p) => pages.iter().find(|i| i.page == p).map(|i| i.r),
        Target::Video(_) | Target::Stay(_) | Target::Audio(..) => None,
    }
}

// ------------------------------------------------------------------ pages generiques
/// Echange les pages `a` et `b` (pages generiques) ; les destinations, retours et l'accueil suivent leur page.
pub fn swap_pages(m: &mut ProjectModel, a: usize, b: usize) {
    let d = &mut m.designs;
    if a == b || a >= d.free.len() || b >= d.free.len() { return; }
    d.free.swap(a, b);
    let sw = |p: usize| if p == a { b } else if p == b { a } else { p };
    for pg in d.free.iter_mut() {
        for it in &mut pg.items {
            if let Some(p) = it.targets_mut().and_then(|t| t.as_mut()).and_then(Target::page_mut) { *p = sw(*p); }
            if let Kind::Slot { ret: crate::design::SlotReturn::Page(p), .. } = &mut it.kind { *p = sw(*p); }
        }
    }
    if let Some(Target::Main(p)) = &mut d.home { *p = sw(*p); }
}

/// Deplace la page generique `from` a la place `to` (les autres glissent) ; destinations, retours et accueil suivent leur page.
pub fn move_page(m: &mut ProjectModel, from: usize, to: usize) {
    move_page_in(&mut m.designs, from, to)
}

/// Deplace une page de `d.free` (voir `with_page_set` pour le menu pop-up) en renumerotant les destinations.
pub fn move_page_in(d: &mut Designs, from: usize, to: usize) {
    let n = d.free.len();
    if from >= n || to >= n || from == to { return; }
    let pg = d.free.remove(from);
    d.free.insert(to, pg);
    // ancienne place -> nouvelle place
    let map = |p: usize| -> usize {
        if p == from { to }
        else if from < to && p > from && p <= to { p - 1 }
        else if to < from && p >= to && p < from { p + 1 }
        else { p }
    };
    for pg in d.free.iter_mut() {
        for it in &mut pg.items {
            if let Some(p) = it.targets_mut().and_then(|t| t.as_mut()).and_then(Target::page_mut) { *p = map(*p); }
            if let Kind::Slot { ret: crate::design::SlotReturn::Page(p), .. } = &mut it.kind { *p = map(*p); }
        }
    }
    if let Some(Target::Main(p)) = &mut d.home { *p = map(*p); }
}

/// Met la page `to` en calques s'il lui en faut : ses elements actuels forment « Calque 1 ».
fn ensure_layered(d: &mut PageDesign) {
    if d.layers.is_empty() {
        d.layers.push(Layer { id: 1, name: "Calque 1".into(), ..Default::default() });
        for it in &mut d.items { it.layer = 1; }
    }
}

/// Deplace (ou copie) l'element `i` de la page generique `from` vers la page `to`, au premier plan de son calque du dessus.
/// Retourne son indice dans la page `to`.
pub fn transfer_item(d: &mut Designs, from: usize, i: usize, to: usize, copy: bool) -> Option<usize> {
    if from == to || to >= d.free.len() || i >= d.free.get(from)?.items.len() { return None; }
    let mut it = if copy { d.free[from].items[i].clone() } else { d.free[from].items.remove(i) };
    // identifiant et navigation propres a une page : l'element arrive sans lien (et les liens qui menaient a lui s'effacent)
    it.id = 0;
    it.nav = Default::default();
    if !copy { d.free[from].prune_nav(); }
    let dst = &mut d.free[to];
    let top = dst.layers.last().map_or(0, |l| l.id);
    Some(insert_item(dst, it, top))
}

/// Deplace (ou copie) le calque `layer` de la page `from`, avec ses elements, au premier plan de la page `to` (meme nom, nouvel
/// identifiant). Retourne son identifiant dans la page `to`.
pub fn transfer_layer(d: &mut Designs, from: usize, layer: u32, to: usize, copy: bool) -> Option<u32> {
    if from == to || to >= d.free.len() { return None; }
    let src = d.free.get(from)?;
    let l = src.layers.iter().find(|l| l.id == layer)?.clone();
    let items: Vec<Item> = src.items.iter().filter(|it| it.layer == layer).cloned().collect();
    if !copy {
        let s = &mut d.free[from];
        s.items.retain(|it| it.layer != layer);
        s.layers.retain(|x| x.id != layer);
        s.normalize_layers();
    }
    let dst = &mut d.free[to];
    ensure_layered(dst);
    let id = dst.layers.iter().map(|x| x.id).max().unwrap_or(0) + 1;
    dst.layers.push(Layer { id, ..l });
    for mut it in items {
        it.layer = id;
        it.id = 0;
        it.nav = Default::default();
        dst.items.push(it);
    }
    dst.normalize_layers();
    if !copy { d.free[from].prune_nav(); }
    Some(id)
}

/// Chapitres de chaque video pour la conversion (instants en secondes, noms) ; `Err` tant qu'une duree utile n'est pas connue
/// (chapitres automatiques).
fn gen_videos(m: &ProjectModel, durations: &HashMap<String, f64>) -> Result<Vec<crate::convert::GenVideo>, String> {
    let mut out = Vec::new();
    for (i, v) in m.videos.iter().enumerate() {
        let d = durations.get(&v.file).copied();
        if v.chapters.is_empty() && v.auto_s.is_some() && d.is_none() {
            return Err(trf!("duration of video {} unknown", i + 1));
        }
        out.push(crate::convert::GenVideo { title: video_title(m, i), chapters: v.chapter_list(d) });
    }
    Ok(out)
}

/// Pages de depart d'un projet qui n'a encore aucune page (grille des videos et pages de chapitres) ; `Ok(false)` s'il a deja des
/// pages ou aucune video. `Err` si une duree necessaire n'est pas encore connue (reessayer plus tard).
pub fn ensure_pages(m: &mut ProjectModel, durations: &HashMap<String, f64>) -> Result<bool, String> {
    if !m.designs.free.is_empty() || m.videos.is_empty() { return Ok(false); }
    let gv = gen_videos(m, durations)?;
    let gen = crate::convert::generate_pages(&gv, &m.title, &m.designs.style)?;
    m.designs.free = gen.free;
    // les vignettes de chapitre des pages de depart suivent les chapitres de la liste de leur video
    m.link_chapters_by_time();
    Ok(true)
}

/// Operation d'alignement de plusieurs elements (ou d'un seul, par rapport a la page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAlign {
    Left,
    CenterH,
    Right,
    Top,
    CenterV,
    Bottom,
    /// repartit les centres a intervalles egaux entre les deux elements les plus eloignes (3 elements ou plus)
    DistributeH,
    DistributeV,
    /// centre l'ensemble (son cadre englobant) sur la page, horizontalement / verticalement
    PageH,
    PageV,
}

/// Aligne les elements `sel` de `items`. Avec au moins deux elements, la reference est leur cadre englobant ; avec un seul, c'est la
/// page (1920x1080). Les elements restent dans la page. Renvoie vrai si quelque chose a bouge.
pub fn align_items(items: &mut [crate::design::Item], sel: &[usize], op: ItemAlign) -> bool {
    // elements tournes : alignes par le rectangle qui les englobe (le cadre suit le meme decalage)
    if !items.iter().any(|it| it.is_rotated()) { return align_frames(items, sel, op); }
    let mut boxes: Vec<crate::design::Item> = items.iter().map(|it| { let mut b = it.clone(); (b.x, b.y, b.w, b.h) = it.bbox(); b.rot = 0.0; b }).collect();
    let moved = align_frames(&mut boxes, sel, op);
    for (it, b) in items.iter_mut().zip(&boxes) {
        let (bx, by, _, _) = it.bbox();
        it.x += b.x - bx;
        it.y += b.y - by;
    }
    moved
}

fn align_frames(items: &mut [crate::design::Item], sel: &[usize], op: ItemAlign) -> bool {
    let mut idx: Vec<usize> = sel.iter().copied().filter(|&i| i < items.len()).collect();
    idx.sort_unstable();
    idx.dedup();
    if idx.is_empty() {
        return false;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &i in &idx {
        let it = &items[i];
        x0 = x0.min(it.x);
        y0 = y0.min(it.y);
        x1 = x1.max(it.x + it.w);
        y1 = y1.max(it.y + it.h);
    }
    let (rx0, ry0, rx1, ry1) = if idx.len() >= 2 { (x0, y0, x1, y1) } else { (0, 0, 1920, 1080) };
    let before: Vec<(i32, i32)> = idx.iter().map(|&i| (items[i].x, items[i].y)).collect();
    match op {
        ItemAlign::Left => idx.iter().for_each(|&i| items[i].x = rx0),
        ItemAlign::Right => idx.iter().for_each(|&i| items[i].x = rx1 - items[i].w),
        ItemAlign::CenterH => idx.iter().for_each(|&i| items[i].x = (rx0 + rx1 - items[i].w) / 2),
        ItemAlign::Top => idx.iter().for_each(|&i| items[i].y = ry0),
        ItemAlign::Bottom => idx.iter().for_each(|&i| items[i].y = ry1 - items[i].h),
        ItemAlign::CenterV => idx.iter().for_each(|&i| items[i].y = (ry0 + ry1 - items[i].h) / 2),
        ItemAlign::DistributeH | ItemAlign::DistributeV => {
            if idx.len() >= 3 {
                let horiz = op == ItemAlign::DistributeH;
                let centre = |it: &crate::design::Item| if horiz { it.x * 2 + it.w } else { it.y * 2 + it.h };
                idx.sort_by_key(|&i| centre(&items[i]));
                let (first, last) = (centre(&items[idx[0]]), centre(&items[*idx.last().unwrap()]));
                let n = idx.len() as i32 - 1;
                for (k, &i) in idx.iter().enumerate() {
                    let c = first + (last - first) * k as i32 / n; // double du centre
                    if horiz { items[i].x = (c - items[i].w) / 2; } else { items[i].y = (c - items[i].h) / 2; }
                }
            }
        }
        ItemAlign::PageH => {
            let dx = (1920 - (x1 - x0)) / 2 - x0;
            idx.iter().for_each(|&i| items[i].x += dx);
        }
        ItemAlign::PageV => {
            let dy = (1080 - (y1 - y0)) / 2 - y0;
            idx.iter().for_each(|&i| items[i].y += dy);
        }
    }
    for &i in &idx {
        let it = &mut items[i];
        it.x = it.x.clamp(0, (1920 - it.w).max(0));
        it.y = it.y.clamp(0, (1080 - it.h).max(0));
    }
    idx.iter().zip(&before).any(|(&i, b)| (items[i].x, items[i].y) != *b)
}

// ------------------------------------------------------------------ recadrage d'une image
/// Recadrage (x, y, largeur, hauteur en fractions 0..1 de l'image) apres un glissement de la poignee `h` jusqu'au point `p` :
/// 0 deplacement (depuis `start`), 1..4 angles haut gauche, haut droit, bas gauche, bas droit, 5..8 cotes gauche, droit, haut,
/// bas, 9 nouveau cadre trace depuis `start`. `ratio` : rapport largeur / hauteur impose, exprime en fractions de l'image.
pub fn crop_drag(h: u8, orig: [f64; 4], start: (f64, f64), p: (f64, f64), ratio: Option<f64>) -> [f64; 4] {
    const MIN: f64 = 0.02;
    let p = (p.0.clamp(0.0, 1.0), p.1.clamp(0.0, 1.0));
    let [x, y, w, hh] = orig;
    let (l, t, r, b) = (x, y, x + w, y + hh);
    // cadre depuis un point fixe (angle oppose, ou depart du trace) vers le point tire
    let from_anchor = |ax: f64, ay: f64| -> [f64; 4] {
        let (sx, sy) = (if p.0 >= ax { 1.0 } else { -1.0 }, if p.1 >= ay { 1.0 } else { -1.0 });
        let (max_w, max_h) = (if sx > 0.0 { 1.0 - ax } else { ax }, if sy > 0.0 { 1.0 - ay } else { ay });
        let (mut cw, mut ch) = ((p.0 - ax).abs().min(max_w), (p.1 - ay).abs().min(max_h));
        if let Some(rn) = ratio.filter(|r| *r > 0.0) {
            cw = cw.max(ch * rn);
            ch = cw / rn;
            if cw > max_w { cw = max_w; ch = cw / rn; }
            if ch > max_h { ch = max_h; cw = ch * rn; }
        }
        let (cw, ch) = (cw.max(MIN), ch.max(MIN));
        let nx = if sx > 0.0 { ax } else { ax - cw };
        let ny = if sy > 0.0 { ay } else { ay - ch };
        [nx.clamp(0.0, 1.0 - cw), ny.clamp(0.0, 1.0 - ch), cw.min(1.0), ch.min(1.0)]
    };
    match h {
        0 => {
            let dx = (p.0 - start.0).clamp(-l, 1.0 - r);
            let dy = (p.1 - start.1).clamp(-t, 1.0 - b);
            [x + dx, y + dy, w, hh]
        }
        1 => from_anchor(r, b),
        2 => from_anchor(l, b),
        3 => from_anchor(r, t),
        4 => from_anchor(l, t),
        9 => from_anchor(start.0, start.1),
        _ => {
            let (mut l, mut t, mut r, mut b) = (l, t, r, b);
            match h {
                5 => l = p.0.min(r - MIN),
                6 => r = p.0.max(l + MIN),
                7 => t = p.1.min(b - MIN),
                _ => b = p.1.max(t + MIN),
            }
            let (mut cw, mut ch) = (r - l, b - t);
            if let Some(rn) = ratio.filter(|r| *r > 0.0) {
                // l'autre dimension suit, centree sur le cadre d'origine
                if h <= 6 {
                    ch = (cw / rn).min(1.0);
                    cw = ch * rn;
                    if h == 5 { l = r - cw; }
                    let cy = (t + b) / 2.0;
                    t = (cy - ch / 2.0).clamp(0.0, 1.0 - ch);
                } else {
                    cw = (ch * rn).min(1.0);
                    ch = cw / rn;
                    if h == 7 { t = b - ch; }
                    let cx = (l + r) / 2.0;
                    l = (cx - cw / 2.0).clamp(0.0, 1.0 - cw);
                }
            }
            [l.clamp(0.0, 1.0 - cw), t.clamp(0.0, 1.0 - ch), cw, ch]
        }
    }
}

/// Plus grand cadre de rapport `ratio` (fractions) centre dans l'image ; toute l'image sans rapport impose.
pub fn crop_full(ratio: Option<f64>) -> [f64; 4] {
    match ratio.filter(|r| *r > 0.0) {
        Some(rn) if rn >= 1.0 => { let h = 1.0 / rn; [0.0, (1.0 - h) / 2.0, 1.0, h] }
        Some(rn) => { let w = rn; [(1.0 - w) / 2.0, 0.0, w, 1.0] }
        None => [0.0, 0.0, 1.0, 1.0],
    }
}
