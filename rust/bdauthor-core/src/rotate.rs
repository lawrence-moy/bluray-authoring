//! Rotation libre des elements (editeur de menu et editeur de jaquette).
//!
//! Un element garde son cadre « a plat » (x, y, largeur, hauteur) et un angle en degres, dans le sens horaire a l'ecran (axe y
//! vers le bas) : il est dessine dans ce cadre puis tourne autour du centre du cadre. Ce module fournit la geometrie (coins,
//! rectangle englobant, passage du plan au repere de l'element) et la rotation d'une image avec lissage.
use crate::palette::RgbaImage;

/// Rectangle (x, y, largeur, hauteur).
pub type Rect = (f64, f64, f64, f64);

/// Angle ramene dans ]-180, 180], arrondi au centieme de degre ; 0 pour une valeur non finie.
pub fn norm(deg: f64) -> f64 {
    if !deg.is_finite() { return 0.0; }
    let mut a = deg % 360.0;
    if a > 180.0 { a -= 360.0; }
    if a <= -180.0 { a += 360.0; }
    let a = (a * 100.0).round() / 100.0;
    if a == -180.0 || a == 0.0 { a.abs() } else { a }
}

/// L'element est-il tourne (angle non nul a un centieme de degre pres) ?
pub fn is_rotated(deg: f64) -> bool { norm(deg) != 0.0 }

/// Angle arrondi au multiple de `step` degres le plus proche (`step` <= 0 : inchange), puis ramene par `norm`.
pub fn snap(deg: f64, step: f64) -> f64 {
    if step <= 0.0 { return norm(deg); }
    norm((deg / step).round() * step)
}

/// Le point `p` tourne de `deg` degres (sens horaire a l'ecran) autour de `c`.
pub fn rotate_pt(p: (f64, f64), c: (f64, f64), deg: f64) -> (f64, f64) {
    let (s, co) = deg.to_radians().sin_cos();
    let (dx, dy) = (p.0 - c.0, p.1 - c.1);
    (c.0 + dx * co - dy * s, c.1 + dx * s + dy * co)
}

/// Centre du cadre.
pub fn center(r: Rect) -> (f64, f64) { (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0) }

/// Coins du cadre tourne : haut gauche, haut droit, bas droit, bas gauche (coins du cadre a plat, une fois tournes).
pub fn corners(r: Rect, deg: f64) -> [(f64, f64); 4] {
    let c = center(r);
    let (x0, y0, x1, y1) = (r.0, r.1, r.0 + r.2, r.1 + r.3);
    [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|p| rotate_pt(p, c, deg))
}

/// Point (u, v) exprime en fractions du cadre a plat (0..1, 0..1), une fois le cadre tourne. (0.5, 0.5) est le centre.
pub fn frame_point(r: Rect, deg: f64, u: f64, v: f64) -> (f64, f64) {
    rotate_pt((r.0 + r.2 * u, r.1 + r.3 * v), center(r), deg)
}

/// Rectangle englobant du cadre tourne.
pub fn bbox(r: Rect, deg: f64) -> Rect {
    if !is_rotated(deg) { return r; }
    let c = corners(r, deg);
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in c { x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x); y1 = y1.max(y); }
    (x0, y0, x1 - x0, y1 - y0)
}

/// Rectangle englobant en pixels entiers (bords arrondis vers l'exterieur).
pub fn bbox_i(r: (i32, i32, i32, i32), deg: f64) -> (i32, i32, i32, i32) {
    if !is_rotated(deg) { return r; }
    let (x, y, w, h) = bbox((r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64), deg);
    // tolerance pour les erreurs d'arrondi des sinus et cosinus (un quart de tour tombe juste)
    const EPS: f64 = 1e-6;
    let (x0, y0) = ((x + EPS).floor() as i32, (y + EPS).floor() as i32);
    (x0, y0, (x + w - EPS).ceil() as i32 - x0, (y + h - EPS).ceil() as i32 - y0)
}

/// Le point `p` du plan, exprime dans le repere du cadre a plat (rotation inverse autour du centre).
pub fn to_local(p: (f64, f64), r: Rect, deg: f64) -> (f64, f64) {
    if !is_rotated(deg) { return p; }
    rotate_pt(p, center(r), -deg)
}

/// Le point `p` est-il dans le cadre tourne ? `pad` : marge autour du cadre (de chaque cote).
pub fn contains(r: Rect, deg: f64, p: (f64, f64), pad: f64) -> bool {
    let (x, y) = to_local(p, r, deg);
    x >= r.0 - pad && x <= r.0 + r.2 + pad && y >= r.1 - pad && y <= r.1 + r.3 + pad
}

/// Vecteur (dx, dy) du plan exprime dans le repere de l'element (pour redimensionner un element tourne).
pub fn to_local_vec(d: (f64, f64), deg: f64) -> (f64, f64) {
    if !is_rotated(deg) { return d; }
    rotate_pt(d, (0.0, 0.0), -deg)
}

/// Redimensionnement d'un element tourne : `local` est le nouveau cadre exprime dans le repere a plat de l'ancien cadre `orig`
/// (meme origine, axes de l'element). Rend le cadre a plat a enregistrer : tourne autour de son propre centre, il occupe a l'ecran
/// la place de `local` tourne autour du centre de `orig` (le bord ou le coin oppose a la poignee ne bouge donc pas).
pub fn place_local(orig: Rect, deg: f64, local: Rect) -> Rect {
    if !is_rotated(deg) { return local; }
    let c = rotate_pt(center(local), center(orig), deg);
    (c.0 - local.2 / 2.0, c.1 - local.3 / 2.0, local.2, local.3)
}

/// Angle (degres, sens horaire, 0 = vers le haut) du point `p` vu depuis le centre `c` : angle donne par la poignee de rotation,
/// placee au-dessus du cadre.
pub fn handle_angle(c: (f64, f64), p: (f64, f64)) -> f64 {
    norm((p.0 - c.0).atan2(c.1 - p.1).to_degrees())
}

/// Angle d'un element (`rot0` au depart) dont la poignee de rotation est tiree de `start` a `p` autour de `c`. `shift` : par pas de 15
/// degres ; sinon il s'aimante a 0, 90, 180 et -90 degres a 3 degres pres, sauf avec `free`.
pub fn turned(rot0: f64, c: (f64, f64), start: (f64, f64), p: (f64, f64), shift: bool, free: bool) -> f64 {
    let a = norm(rot0 + handle_angle(c, p) - handle_angle(c, start));
    if shift { return snap(a, 15.0); }
    let right = snap(a, 90.0);
    if !free && (a - right).abs() <= 3.0 { right } else { a }
}

/// Image `img` tournee de `deg` degres (sens horaire) autour du point `pivot` (en pixels de `img`, coins des pixels en
/// coordonnees entieres). Rend l'image tournee (transparente autour) et la position de son coin haut gauche par rapport a celui de
/// `img`. Un quart de tour exact est fait sans lissage ; sinon interpolation bilineaire (alpha premultiplie).
pub fn rotate_image(img: &RgbaImage, deg: f64, pivot: (f64, f64)) -> (RgbaImage, (i32, i32)) {
    let a = norm(deg);
    let (w, h) = (img.width as f64, img.height as f64);
    // rectangle englobant de l'image tournee autour du pivot
    let pts = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|p| rotate_pt(p, pivot, a));
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in pts { x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x); y1 = y1.max(y); }
    if img.width == 0 || img.height == 0 { return (RgbaImage::new(0, 0), (x0.round() as i32, y0.round() as i32)); }
    if a == 0.0 { return (img.clone(), (0, 0)); }
    let q = a / 90.0;
    if (q - q.round()).abs() < 1e-9 {
        let quarters = (q.round() as i64).rem_euclid(4) as u32;
        return (crate::cover::rotate_quarters(img, quarters), (x0.round() as i32, y0.round() as i32));
    }
    let (ox, oy) = (x0.floor() as i32, y0.floor() as i32);
    let (ow, oh) = ((x1.ceil() as i32 - ox).max(1) as u32, (y1.ceil() as i32 - oy).max(1) as u32);
    let mut out = RgbaImage::new(ow, oh);
    let (s, c) = a.to_radians().sin_cos();
    let (iw, ih) = (img.width as i64, img.height as i64);
    let src = &img.data;
    // pixel source (alpha premultiplie), transparent hors de l'image
    let px = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= iw || y >= ih { return [0.0; 4]; }
        let i = ((y * iw + x) * 4) as usize;
        let al = src[i + 3] as f32 / 255.0;
        [src[i] as f32 * al, src[i + 1] as f32 * al, src[i + 2] as f32 * al, src[i + 3] as f32]
    };
    for j in 0..oh {
        for i in 0..ow {
            // centre du pixel de sortie, ramene dans l'image source par la rotation inverse
            let (dx, dy) = (ox as f64 + i as f64 + 0.5 - pivot.0, oy as f64 + j as f64 + 0.5 - pivot.1);
            let sx = pivot.0 + dx * c + dy * s - 0.5;
            let sy = pivot.1 - dx * s + dy * c - 0.5;
            if sx <= -1.0 || sy <= -1.0 || sx >= w || sy >= h { continue; }
            let (fx, fy) = (sx.floor(), sy.floor());
            let (tx, ty) = ((sx - fx) as f32, (sy - fy) as f32);
            let (xi, yi) = (fx as i64, fy as i64);
            let (p00, p10, p01, p11) = (px(xi, yi), px(xi + 1, yi), px(xi, yi + 1), px(xi + 1, yi + 1));
            let mut v = [0.0f32; 4];
            for k in 0..4 {
                let top = p00[k] + (p10[k] - p00[k]) * tx;
                let bot = p01[k] + (p11[k] - p01[k]) * tx;
                v[k] = top + (bot - top) * ty;
            }
            if v[3] < 0.5 { continue; }
            let al = v[3] / 255.0;
            let o = ((j * ow + i) * 4) as usize;
            out.data[o] = (v[0] / al).round().clamp(0.0, 255.0) as u8;
            out.data[o + 1] = (v[1] / al).round().clamp(0.0, 255.0) as u8;
            out.data[o + 2] = (v[2] / al).round().clamp(0.0, 255.0) as u8;
            out.data[o + 3] = v[3].round().clamp(0.0, 255.0) as u8;
        }
    }
    (out, (ox, oy))
}
