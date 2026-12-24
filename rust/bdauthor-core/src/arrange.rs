//! Aimantation et alignement de cadres (x, y, largeur, hauteur), communs a l'editeur de menus (pixels entiers du plan) et a
//! l'editeur de jaquette (mm). Le calcul est fait dans l'unite de chacun.
use std::ops::{Add, Div, Mul, Sub};

/// Unite d'un editeur : `i32` (pixels, divisions entieres) ou `f64` (mm).
pub trait Unit: Copy + PartialOrd + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Div<Output = Self> + From<i32> {}
impl Unit for i32 {}
impl Unit for f64 {}

pub type Frame<T> = (T, T, T, T);

/// Bords qui bougent sur un axe : `Both` (deplacement), `Near` (bord gauche ou haut), `Far` (bord droit ou bas) ou `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edges { Both, Near, Far, None }

/// Aimante un segment (position, longueur) sur la plus proche des `lines` a moins de `thr` : ses bords et son centre s'il se
/// deplace, sinon le seul bord qui bouge. Rend le segment et la ligne trouvee.
pub fn snap_axis<T: Unit>(edges: Edges, (pos, len): (T, T), lines: &[T], thr: T) -> ((T, T), Option<T>) {
    let abs = |v: T| if v < T::from(0) { T::from(0) - v } else { v };
    let (near, middle, far) = (pos, pos + len / T::from(2), pos + len);
    let moving = match edges { Edges::Both => vec![near, middle, far], Edges::Near => vec![near], Edges::Far => vec![far], Edges::None => vec![] };
    let mut best: Option<(T, T)> = None;
    for e in moving {
        for &l in lines {
            let d = l - e;
            if abs(d) <= thr && best.map_or(true, |(b, _)| abs(d) < abs(b)) { best = Some((d, l)); }
        }
    }
    let Some((d, l)) = best else { return ((pos, len), None) };
    let moved = match edges { Edges::Both => (pos + d, len), Edges::Near => (pos + d, len - d), _ => (pos, len + d) };
    (moved, Some(l))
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

/// Aligne les cadres `sel` (indices ; ceux hors liste sont ignores). Avec au moins deux cadres, la reference est leur cadre
/// englobant ; avec un seul, c'est la page (largeur, hauteur). `fix` s'applique ensuite a chacun (bornes, arrondi). Renvoie vrai
/// si quelque chose a bouge.
pub fn align<T: Unit>(frames: &mut [Frame<T>], sel: &[usize], op: ItemAlign, page: (T, T), fix: impl Fn(&mut Frame<T>)) -> bool {
    use ItemAlign::*;
    let mut idx: Vec<usize> = sel.iter().copied().filter(|&i| i < frames.len()).collect();
    idx.sort_unstable();
    idx.dedup();
    let Some(&first) = idx.first() else { return false };
    let (zero, two) = (T::from(0), T::from(2));
    let min = |a: T, b: T| if b < a { b } else { a };
    let max = |a: T, b: T| if b > a { b } else { a };
    let (x, y, w, h) = frames[first];
    let (mut x0, mut y0, mut x1, mut y1) = (x, y, x + w, y + h);
    for &i in &idx {
        let (x, y, w, h) = frames[i];
        (x0, y0, x1, y1) = (min(x0, x), min(y0, y), max(x1, x + w), max(y1, y + h));
    }
    let (rx0, ry0, rx1, ry1) = if idx.len() >= 2 { (x0, y0, x1, y1) } else { (zero, zero, page.0, page.1) };
    let before: Vec<(T, T)> = idx.iter().map(|&i| (frames[i].0, frames[i].1)).collect();
    if matches!(op, DistributeH | DistributeV) {
        if idx.len() >= 3 {
            // centres doubles : pas de demi-pixel perdu en entiers
            let centre = |f: &Frame<T>| if op == DistributeH { f.0 * two + f.2 } else { f.1 * two + f.3 };
            idx.sort_by(|&a, &b| centre(&frames[a]).partial_cmp(&centre(&frames[b])).unwrap_or(std::cmp::Ordering::Equal));
            let (first, last) = (centre(&frames[idx[0]]), centre(&frames[idx[idx.len() - 1]]));
            let n = T::from(idx.len() as i32 - 1);
            for (k, &i) in idx.iter().enumerate() {
                let c = first + (last - first) * T::from(k as i32) / n;
                let f = &mut frames[i];
                if op == DistributeH { f.0 = (c - f.2) / two; } else { f.1 = (c - f.3) / two; }
            }
        }
    } else {
        for &i in &idx {
            let f = &mut frames[i];
            match op {
                Left => f.0 = rx0,
                Right => f.0 = rx1 - f.2,
                CenterH => f.0 = (rx0 + rx1 - f.2) / two,
                Top => f.1 = ry0,
                Bottom => f.1 = ry1 - f.3,
                CenterV => f.1 = (ry0 + ry1 - f.3) / two,
                PageH => f.0 = f.0 + ((page.0 - (x1 - x0)) / two - x0),
                PageV => f.1 = f.1 + ((page.1 - (y1 - y0)) / two - y0),
                DistributeH | DistributeV => {}
            }
        }
    }
    for &i in &idx { fix(&mut frames[i]); }
    // `before` suit l'ordre des indices, que la repartition a pu changer
    idx.sort_unstable();
    idx.iter().zip(&before).any(|(&i, b)| (frames[i].0, frames[i].1) != *b)
}
