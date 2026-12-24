//! Images et commandes des boutons d'une page (menu principal ou pop-up).
use super::{Decor, Renderer, Result};
use crate::action::{button_action, resolve, slot_return, ButtonAction, Place, Step};
use crate::design::{Item, Kind, PageDesign};
use crate::ffmpeg::{self, Error, Tools};
use crate::i18n::tr;
use crate::ig::py_round;
use crate::menu::MenuButton;
use crate::mobj::Command;
use crate::palette::RgbaImage;
use crate::style::ButtonStyle;
use crate::trf;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Image `img` centree dans un cadre transparent de `w` x `h` (rognee si plus grande).
fn recenter(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.width == w && img.height == h {
        return img.clone();
    }
    let mut out = RgbaImage::new(w, h);
    let (dx, dy) = ((w as i64 - img.width as i64) / 2, (h as i64 - img.height as i64) / 2);
    for y in 0..img.height as i64 {
        for x in 0..img.width as i64 {
            let (tx, ty) = (x + dx, y + dy);
            if tx >= 0 && ty >= 0 && tx < w as i64 && ty < h as i64 {
                out.set(tx as u32, ty as u32, img.pixel(x as u32, y as u32));
            }
        }
    }
    out
}

/// Morceau (x0, y0, w, h) d'une image.
fn sub_image(img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            out.set(x, y, img.pixel(x0 + x, y0 + y));
        }
    }
    out
}

/// Applique `f` a chaque etat en conservant le partage des etats identiques ; retourne aussi le nombre d'images distinctes.
fn map_states(st: [Arc<RgbaImage>; 3], f: &dyn Fn(&RgbaImage) -> RgbaImage) -> ([Arc<RgbaImage>; 3], u64) {
    let n = Arc::new(f(&st[0]));
    let s = if Arc::ptr_eq(&st[1], &st[0]) { n.clone() } else { Arc::new(f(&st[1])) };
    let a = if Arc::ptr_eq(&st[2], &st[1]) { s.clone() } else if Arc::ptr_eq(&st[2], &st[0]) { n.clone() } else { Arc::new(f(&st[2])) };
    let distinct = 1 + (!Arc::ptr_eq(&s, &n)) as u64 + (!Arc::ptr_eq(&a, &s) && !Arc::ptr_eq(&a, &n)) as u64;
    ([n, s, a], distinct)
}

/// Contenu d'une vignette : libelle, et image prise dans `source` a l'instant `at`.
pub(super) struct SlotSpec { pub(super) label: String, pub(super) source: PathBuf, pub(super) at: Option<f64>, pub(super) duration: f64 }

/// Ce dont `page_buttons` a besoin en plus de la page elle-meme.
pub(super) struct ButtonEnv<'a> {
    pub(super) tools: &'a Tools,
    pub(super) renderer: &'a dyn Renderer,
    /// style des boutons du projet
    pub(super) style: &'a ButtonStyle,
    /// chemin complet d'un fichier du projet
    pub(super) abs: &'a dyn Fn(&str) -> PathBuf,
    /// dessin a plat d'un texte ou d'une image cliquable, a une echelle donnee (sans sa rotation, appliquee au bouton entier)
    pub(super) to_decor: &'a dyn Fn(&Item, f64) -> Option<Decor>,
    /// contenu d'une vignette
    pub(super) slot_spec: &'a dyn Fn(&Item) -> Option<SlotSpec>,
    /// la page et son menu
    pub(super) at: Place,
    /// commandes d'un bouton d'apres ce qu'il demande et ou il mene (jamais vides)
    pub(super) commands: &'a dyn Fn(ButtonAction, Step) -> Vec<Command>,
    /// echelle du plan 1920 vers le menu, taille du menu
    pub(super) s: f64,
    pub(super) plane: (u32, u32),
    /// identifiants des langues de sous-titres du projet, dans l'ordre : le rang est le numero de piste
    pub(super) langs: &'a [u32],
    /// sons des menus : fichier (tel qu'ecrit dans le style) -> identifiant dans sound.bdmv
    pub(super) sounds: &'a BTreeMap<String, u8>,
}

/// Boutons (et surface d'objets graphiques de chacun) de la page `e.at` d'apres sa mise en page.
/// `decor` : textes et images non cliquables a l'echelle du menu.
pub(super) fn page_buttons(e: &ButtonEnv, design: &PageDesign, decor: &[(usize, Decor)]) -> Result<(Vec<MenuButton>, Vec<u64>, Vec<u32>)> {
    let (renderer, s) = (e.renderer, e.s);
    let (mut buttons, mut pix) = (Vec::new(), Vec::new());
    let mut item_nav: Vec<(u32, crate::design::NavLinks)> = Vec::new();
    for (idx, it) in design.items.iter().enumerate() {
        // seuls les boutons du disque continuent (meme regle que la simulation et le verificateur)
        let Some(action) = button_action(it, &e.at) else { continue };
        let mut commands = (e.commands)(action, resolve(action, slot_return(it), &e.at));
        let (x, y, w, h) = it.scaled(s);
        let st = it.look.style.as_ref().unwrap_or(e.style).scaled(s);
        let (mx, my) = st.margins(w, h);
        let (bx, by, bw, bh) = (x - mx, y - my, w + 2 * mx, h + 2 * my);
        let skin = &it.look.skin;
        let skinned = skin.has_normal() && !matches!(it.kind, Kind::Slot { .. });
        // dessin des etats pour un style donne (appele une fois par image du halo anime)
        type Draw<'d> = Box<dyn Fn(&ButtonStyle) -> Result<[Arc<RgbaImage>; 3]> + 'd>;
        let skin_draw = || -> Draw<'_> {
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let paths = [one(skin.normal_file()), one(&skin.selected), one(&skin.activated)];
            Box::new(move |st: &ButtonStyle| renderer.skin_button(&paths, w as u32, h as u32, st).map_err(Error::Format))
        };
        let draw: Draw<'_> = match &it.kind {
            Kind::Slot { thumb_h, video, .. } => {
                let sp = (e.slot_spec)(it).ok_or_else(|| Error::Format(trf!("thumbnail: video {} does not exist", video.map_or(0, |v| v + 1))))?;
                let th = py_round(*thumb_h as f64 * s) as i32;
                let thumb = ffmpeg::extract_thumbnail_rgba(e.tools, &sp.source, (w as u32, th as u32), sp.at, sp.duration)?;
                let label = sp.label.clone();
                Box::new(move |st: &ButtonStyle| Ok(renderer.thumb_button(&thumb, &label, w as u32, h as u32, th as u32, st)))
            }
            _ if skinned => skin_draw(),
            Kind::Nav { text, .. } => {
                let text = text.clone();
                Box::new(move |st: &ButtonStyle| Ok(renderer.text_button(&text, w as u32, h as u32, st)))
            }
            _ => {
                let Some(d) = (e.to_decor)(it, s) else { continue };
                let d = d.shifted(-x, -y);
                Box::new(move |st: &ButtonStyle| Ok(renderer.decor_button(&d, w as u32, h as u32, st)))
            }
        };
        let mut states = draw(&st)?;
        let mut frames: Vec<Arc<RgbaImage>> = Vec::new();
        if skinned && skin.anim_frames() > 0 {
            // animation fournie par l'auteur : chaque image remplace l'image « selectionne » (effets du style appliques)
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let mut all = Vec::new();
            for f in &skin.sel_frames {
                let paths = [one(skin.normal_file()), one(f), one(&skin.activated)];
                all.push(renderer.skin_button(&paths, w as u32, h as u32, &st).map_err(|m| Error::Format(trf!("animation ({}): {}", f, m)))?[1].clone());
            }
            states[1] = all.remove(0);
            frames = all;
        } else {
            // halo anime : images suivantes de l'etat selectionne, halo de plus en plus petit puis de nouveau grand
            for i in 1..st.pulse_frames() {
                frames.push(draw(&st.pulse_style(i))?[1].clone());
            }
        }
        // etat normal anime (images de l'auteur) : chaque image passe par les effets de l'etat normal (assombrissement)
        let mut nframes: Vec<Arc<RgbaImage>> = Vec::new();
        if skinned && skin.normal_anim_frames() >= 2 {
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let mut all = Vec::new();
            for f in &skin.normal_frames {
                let paths = [one(f), one(&skin.selected), one(&skin.activated)];
                all.push(renderer.skin_button(&paths, w as u32, h as u32, &st).map_err(|m| Error::Format(trf!("animation ({}): {}", f, m)))?[0].clone());
            }
            // la premiere image est deja l'etat normal ; les suivantes forment l'animation
            nframes = all.into_iter().skip(1).collect();
        }
        // element tourne : chaque image (bouton centre, halo compris) tourne autour de son centre ; le bouton du disque est le
        // rectangle qui l'englobe
        let angle = it.angle();
        let (bx, by, bw, bh, states, frames, nframes) = if crate::rotate::is_rotated(angle) {
            let (cw0, ch0) = (bw.max(1) as u32, bh.max(1) as u32);
            let pivot = (bw.max(1) as f64 / 2.0, bh.max(1) as f64 / 2.0);
            let spin = |im: &RgbaImage| crate::rotate::rotate_image(&recenter(im, cw0, ch0), angle, pivot);
            let (n0, off) = spin(&states[0]);
            let (rw, rh) = (n0.width as i32, n0.height as i32);
            let same = |im: &RgbaImage| { let (r, _) = spin(im); Arc::new(recenter(&r, rw as u32, rh as u32)) };
            let n = Arc::new(n0);
            let sl = if Arc::ptr_eq(&states[1], &states[0]) { n.clone() } else { same(&states[1]) };
            let ac = if Arc::ptr_eq(&states[2], &states[1]) { sl.clone() } else if Arc::ptr_eq(&states[2], &states[0]) { n.clone() } else { same(&states[2]) };
            let frames: Vec<Arc<RgbaImage>> = frames.iter().map(|f| same(f)).collect();
            let nframes: Vec<Arc<RgbaImage>> = nframes.iter().map(|f| same(f)).collect();
            (bx + off.0, by + off.1, rw, rh, [n, sl, ac], frames, nframes)
        } else { (bx, by, bw, bh, states, frames, nframes) };
        // textes et images places au-dessus de ce bouton dans l'ordre de superposition : poses sur ses images
        let above: Vec<Decor> = decor.iter().filter(|(i, d)| *i > idx && d.intersects((bx, by, bw, bh))).map(|(_, d)| d.shifted(-bx, -by)).collect();
        let cover = |im: Arc<RgbaImage>| if above.is_empty() { im } else { renderer.overlay([im.clone(), im.clone(), im], &above)[0].clone() };
        let states = if above.is_empty() { states } else { renderer.overlay(states, &above) };
        let frames: Vec<Arc<RgbaImage>> = frames.into_iter().map(cover).collect();
        let nframes: Vec<Arc<RgbaImage>> = nframes.into_iter().map(cover).collect();
        // taille attendue, puis rognage aux bords du menu (le halo ne doit pas deborder du plan graphique)
        let (l, t) = ((-bx).max(0), (-by).max(0));
        let (r, b) = ((bx + bw - e.plane.0 as i32).max(0), (by + bh - e.plane.1 as i32).max(0));
        let (cw, ch) = ((bw - l - r).max(1) as u32, (bh - t - b).max(1) as u32);
        let fit = |im: &RgbaImage| {
            let full = recenter(im, bw.max(1) as u32, bh.max(1) as u32);
            if (l, t, r, b) == (0, 0, 0, 0) { full } else { sub_image(&full, l as u32, t as u32, cw, ch) }
        };
        let (states, distinct) = map_states(states, &fit);
        let frames: Vec<Arc<RgbaImage>> = frames.iter().map(|im| Arc::new(fit(im))).collect();
        let nframes: Vec<Arc<RgbaImage>> = nframes.iter().map(|im| Arc::new(fit(im))).collect();
        // une animation a son propre exemplaire de l'image de depart (objets consecutifs)
        let distinct = if frames.is_empty() { distinct } else { distinct + frames.len() as u64 + 1 };
        let distinct = if nframes.is_empty() { distinct } else { distinct + nframes.len() as u64 + 1 };
        let [nrm, sel, act] = states;
        let mut btn = MenuButton::new("", 0, bx + l, by + t, vec![nrm, sel, act]);
        // sons du bouton (les siens, sinon ceux du style du projet ; independants de l'apparence)
        let snd = |f: &str| if f.is_empty() { 0xFF } else { e.sounds.get(f).copied().unwrap_or(0xFF) };
        let (s_sel, s_act) = it.look.sounds(e.style);
        btn.sound_select = snd(s_sel);
        btn.sound_activate = snd(s_act);
        btn.sel_frames = frames;
        btn.normal_once = !nframes.is_empty() && skin.normal_once;
        btn.normal_frames = nframes;
        btn.sel_once = skinned && skin.anim_frames() > 1 && skin.sel_once;
        // sous-titres choisis par le bouton : regles avant ses autres commandes
        match it.sub {
            crate::design::SubChoice::Keep => {}
            crate::design::SubChoice::Off => commands.insert(0, crate::mobj::set_pg_stream(None)),
            crate::design::SubChoice::Lang(id) => {
                let rank = e.langs.iter().position(|l| *l == id).ok_or_else(|| Error::Format(tr("subtitles of a button: the chosen language no longer exists in the language list").into()))?;
                commands.insert(0, crate::mobj::set_pg_stream(Some(rank)));
            }
        }
        btn.commands = commands;
        buttons.push(btn);
        item_nav.push((it.id, it.nav));
        pix.push(distinct * cw as u64 * ch as u64);
    }
    // voisins choisis a la main (les liens vers un element qui n'est pas un bouton du disque restent automatiques)
    let pos: std::collections::HashMap<u32, usize> = item_nav.iter().enumerate().filter(|(_, (id, _))| *id != 0).map(|(k, (id, _))| (*id, k)).collect();
    for (k, (_, nav)) in item_nav.iter().enumerate() {
        for d in 0..4 {
            buttons[k].nav_set[d] = match nav.get(d) {
                crate::design::NavLink::Auto => None,
                crate::design::NavLink::Stay => Some(k as u16),
                crate::design::NavLink::Item(id) => pos.get(&id).map(|p| *p as u16),
            };
        }
    }
    let ids = item_nav.iter().map(|(id, _)| *id).collect();
    Ok((buttons, pix, ids))
}

/// `top` pose sur `under` (meme taille ; alpha non premultiplie, operateur « par-dessus »).
fn over(under: &RgbaImage, top: &RgbaImage) -> RgbaImage {
    let mut out = under.clone();
    for (o, t) in out.data.chunks_exact_mut(4).zip(top.data.chunks_exact(4)) {
        let (ta, ua) = (t[3] as u32, o[3] as u32);
        if ta == 255 || ua == 0 { o.copy_from_slice(t); continue; }
        if ta == 0 { continue; }
        // alpha resultat et couleurs ponderees, en 1/255
        let a = ta * 255 + ua * (255 - ta);
        for c in 0..3 {
            o[c] = ((t[c] as u32 * ta * 255 + o[c] as u32 * ua * (255 - ta) + a / 2) / a) as u8;
        }
        o[3] = ((a + 127) / 255) as u8;
    }
    out
}

/// Menu pop-up (pas de fond sous le menu) : pose les images du bouton sur `layer` (decor place sous lui, meme taille que le
/// bouton). Les images partagees entre etats le restent.
pub(super) fn underlay(b: &mut MenuButton, layer: &RgbaImage) {
    let mut done: Vec<(*const RgbaImage, Arc<RgbaImage>)> = Vec::new();
    let mut put = |im: &Arc<RgbaImage>| -> Arc<RgbaImage> {
        if let Some((_, r)) = done.iter().find(|(p, _)| *p == Arc::as_ptr(im)) { return r.clone(); }
        let r = if (im.width, im.height) == (layer.width, layer.height) { Arc::new(over(layer, im)) } else { im.clone() };
        done.push((Arc::as_ptr(im), r.clone()));
        r
    };
    b.images = b.images.iter().map(&mut put).collect();
    b.sel_frames = b.sel_frames.iter().map(&mut put).collect();
    b.normal_frames = b.normal_frames.iter().map(&mut put).collect();
}

/// Morceaux visibles de `layer` (decor d'une page de menu pop-up) hors des rectangles des boutons : (x, y, image). Le plan est
/// decoupe en bandes horizontales aux bords des boutons ; dans chaque bande, chaque suite de cases libres donne au plus un
/// morceau, rogne a son contenu (8 x 8 pixels au moins quand la place le permet). Les morceaux ne recouvrent aucun bouton.
pub(super) fn decor_pieces(layer: &RgbaImage, rects: &[(i32, i32, i32, i32)]) -> Vec<(i32, i32, RgbaImage)> {
    let (w, h) = (layer.width as i32, layer.height as i32);
    let mut xs: Vec<i32> = vec![0, w];
    let mut ys: Vec<i32> = vec![0, h];
    for r in rects {
        xs.extend([r.0.clamp(0, w), (r.0 + r.2).clamp(0, w)]);
        ys.extend([r.1.clamp(0, h), (r.1 + r.3).clamp(0, h)]);
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let covered = |x0: i32, x1: i32, y0: i32, y1: i32| {
        let (cx, cy) = ((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0);
        rects.iter().any(|r| cx > r.0 as f64 && cx < (r.0 + r.2) as f64 && cy > r.1 as f64 && cy < (r.1 + r.3) as f64)
    };
    let alpha = |x: i32, y: i32| layer.data[((y * w + x) * 4 + 3) as usize];
    let mut out = Vec::new();
    for yb in ys.windows(2) {
        let (y0, y1) = (yb[0], yb[1]);
        let mut i = 0;
        while i + 1 < xs.len() {
            if covered(xs[i], xs[i + 1], y0, y1) { i += 1; continue; }
            let x0 = xs[i];
            while i + 1 < xs.len() && !covered(xs[i], xs[i + 1], y0, y1) { i += 1; }
            let x1 = xs[i];
            // contenu de la zone [x0, x1) x [y0, y1)
            let (mut l, mut t, mut r, mut b) = (i32::MAX, i32::MAX, -1, -1);
            for y in y0..y1 {
                for x in x0..x1 {
                    if alpha(x, y) != 0 { l = l.min(x); r = r.max(x); t = t.min(y); b = b.max(y); }
                }
            }
            if r < 0 { continue; }
            // 8 x 8 au moins, sans sortir de la zone
            let grow = |lo: i32, hi: i32, min: i32, max: i32| -> (i32, i32) {
                let need = (8 - (hi - lo + 1)).max(0);
                let lo2 = (lo - need / 2).max(min);
                let hi2 = (lo2 + (hi - lo + 1 + need) - 1).min(max - 1);
                (lo2.min(lo), hi2.max(hi))
            };
            let (l, r) = grow(l, r, x0, x1);
            let (t, b) = grow(t, b, y0, y1);
            out.push((l, t, sub_image(layer, l as u32, t as u32, (r - l + 1) as u32, (b - t + 1) as u32)));
        }
    }
    out
}
