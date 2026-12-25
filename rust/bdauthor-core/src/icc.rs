//! Couleurs d'impression sans dependance : lecture des profils ICC CMJN (tables `mft1`, `mft2`, `mAB `, `mBA `), conversion
//! sRGB -> CMJN pour l'export, epreuvage a l'ecran (sRGB -> CMJN -> sRGB) et profil sRGB genere pour marquer les exports RVB.
//!
//! Chemin d'une couleur : sRGB (8 bits) -> lineaire -> XYZ D50 (matrice sRGB adaptee par Bradford, celle des profils ICC) ->
//! espace de connexion du profil (Lab ou XYZ, encode selon le type de table) -> table B2A du profil -> CMJN. Les conversions sont
//! precalculees sur une grille 33 x 33 x 33 puis interpolees : une feuille de plusieurs dizaines de millions de pixels se convertit
//! en une ou deux secondes.
use crate::i18n::tr;
use crate::json::Value;
use crate::palette::RgbaImage;
use std::path::Path;
use std::sync::Arc;

// ------------------------------------------------------------------ reglage du projet
/// Intention de rendu : comment les couleurs que l'imprimeur ne peut pas reproduire sont ramenees dans sa gamme.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Intent {
    /// Toute la gamme est comprimee : les rapports entre couleurs sont gardes (photos, degrades).
    #[default]
    Perceptual,
    /// Les couleurs reproductibles sont exactes, les autres ramenees au plus proche (aplats, couleurs de marque).
    Relative,
}

impl Intent {
    pub const ALL: [Intent; 2] = [Intent::Perceptual, Intent::Relative];
    pub fn name(self) -> &'static str { match self { Intent::Perceptual => "perceptual", Intent::Relative => "relative_colorimetric" } }
    pub fn from_name(s: &str) -> Option<Intent> { Intent::ALL.into_iter().find(|i| i.name() == s) }
    pub fn label(self) -> &'static str { match self { Intent::Perceptual => tr("Perceptual"), Intent::Relative => tr("Relative colorimetric") } }
    /// Rang de la table B2A / A2B correspondante dans le profil (0 : perceptuelle, 1 : colorimetrique relative).
    fn index(self) -> usize { match self { Intent::Perceptual => 0, Intent::Relative => 1 } }
}

/// Couleurs des exports de la jaquette et de l'etiquette (cle de projet « print_color »).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct PrintColor {
    /// export en CMJN (sinon RVB, marque sRGB)
    pub cmyk: bool,
    /// profil ICC CMJN de l'imprimeur (vide : conversion approchee sans profil)
    pub profile: String,
    pub intent: Intent,
}

impl PrintColor {
    pub fn is_default(&self) -> bool { *self == PrintColor::default() }

    pub fn to_value(&self) -> Option<Value> {
        if self.is_default() { return None; }
        let mut o = vec![("mode".to_string(), Value::Str(if self.cmyk { "cmyk" } else { "rgb" }.into()))];
        if !self.profile.is_empty() { o.push(("profile".into(), Value::Str(self.profile.clone()))); }
        o.push(("intent".into(), Value::Str(self.intent.name().into())));
        Some(Value::Obj(o))
    }

    pub fn from_value(v: Option<&Value>) -> PrintColor {
        let Some(v) = v else { return PrintColor::default() };
        PrintColor {
            cmyk: v.get("mode").and_then(Value::as_str) == Some("cmyk"),
            profile: v.get("profile").and_then(Value::as_str).unwrap_or("").to_string(),
            intent: v.get("intent").and_then(Value::as_str).and_then(Intent::from_name).unwrap_or_default(),
        }
    }

    /// Chemin du profil (relatif au dossier du projet `base`), ou `None` sans profil.
    pub fn profile_path(&self, base: &Path) -> Option<std::path::PathBuf> {
        if self.profile.trim().is_empty() { return None; }
        let p = Path::new(self.profile.trim());
        Some(if p.is_absolute() { p.to_path_buf() } else { base.join(p) })
    }

    /// Couleurs de sortie pretes pour l'export : RVB, ou CMJN (profil lu et conversion precalculee).
    pub fn output(&self, base: &Path) -> Result<ColorOut, String> {
        if !self.cmyk { return Ok(ColorOut::Rgb); }
        let profile = match self.profile_path(base) {
            Some(p) => Some(Arc::new(load_cmyk(&p)?)),
            None => None,
        };
        Ok(ColorOut::Cmyk(Arc::new(CmykTransform::new(profile, self.intent))))
    }
}

/// Couleurs d'un export.
#[derive(Clone)]
pub enum ColorOut {
    /// RVB marque sRGB
    Rgb,
    Cmyk(Arc<CmykTransform>),
}

impl ColorOut {
    pub fn is_cmyk(&self) -> bool { matches!(self, ColorOut::Cmyk(_)) }
}

// ------------------------------------------------------------------ lecture binaire
fn bad() -> String { tr("Invalid or truncated ICC profile").to_string() }
fn u8_at(d: &[u8], o: usize) -> Result<u8, String> { d.get(o).copied().ok_or_else(bad) }
fn be16(d: &[u8], o: usize) -> Result<u16, String> { d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(bad) }
fn be32(d: &[u8], o: usize) -> Result<u32, String> { d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(bad) }
fn s15(d: &[u8], o: usize) -> Result<f64, String> { Ok(be32(d, o)? as i32 as f64 / 65536.0) }
fn sig(d: &[u8], o: usize) -> Result<[u8; 4], String> { d.get(o..o + 4).map(|b| [b[0], b[1], b[2], b[3]]).ok_or_else(bad) }

// ------------------------------------------------------------------ elements d'une table
#[derive(Clone, Debug)]
enum Curve {
    /// table (vide : identite), valeurs 0..1 echantillonnees regulierement
    Table(Vec<f64>),
    Gamma(f64),
    /// courbe parametrique ICC : type et parametres (g, a, b, c, d, e, f)
    Para(u16, [f64; 7]),
}

impl Curve {
    fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        let y = match self {
            Curve::Table(t) if t.len() < 2 => x,
            Curve::Table(t) => {
                let p = x * (t.len() - 1) as f64;
                let i = (p.floor() as usize).min(t.len() - 2);
                let f = p - i as f64;
                t[i] + (t[i + 1] - t[i]) * f
            }
            Curve::Gamma(g) => x.powf(*g),
            Curve::Para(kind, p) => {
                let [g, a, b, c, d, e, f] = *p;
                let pw = |v: f64| if v > 0.0 { v.powf(g) } else { 0.0 };
                match kind {
                    0 => pw(x),
                    1 => if a != 0.0 && x >= -b / a { pw(a * x + b) } else { 0.0 },
                    2 => if a != 0.0 && x >= -b / a { pw(a * x + b) + c } else { c },
                    3 => if x >= d { pw(a * x + b) } else { c * x },
                    _ => if x >= d { pw(a * x + b) + e } else { c * x + f },
                }
            }
        };
        y.clamp(0.0, 1.0)
    }
}

/// Interpolation tetraedrique dans un cube : poids et sommet (0 ou 1 par axe) des quatre points du tetraedre qui contient `f`. La
/// diagonale du cube en est une arete : un gris ne depend que de points gris, il ne prend pas la teinte des couleurs voisines.
fn tetrahedron(f: [f64; 3]) -> [(f64, [usize; 3]); 4] {
    let mut o = [0usize, 1, 2];
    o.sort_by(|&a, &b| f[b].total_cmp(&f[a]));
    let mut p = [(1.0 - f[o[0]], [0; 3]); 4];
    for k in 0..3 {
        p[k + 1].1 = p[k].1;
        p[k + 1].1[o[k]] = 1;
        p[k + 1].0 = f[o[k]] - if k < 2 { f[o[k + 1]] } else { 0.0 };
    }
    p
}

/// Table multidimensionnelle : `grid[k]` points sur l'entree k (la premiere varie le plus lentement), `out` sorties par point.
#[derive(Clone, Debug)]
struct Clut {
    grid: Vec<usize>,
    out: usize,
    data: Vec<f64>,
    /// interpolation lineaire sur toutes les entrees : table qui part du Lab, ou les gris ne sont pas sur la diagonale
    linear: bool,
}

impl Clut {
    fn new(grid: Vec<usize>, out: usize, data: Vec<f64>) -> Result<Clut, String> {
        let n: usize = grid.iter().product::<usize>() * out;
        if grid.iter().any(|&g| g == 0) || data.len() != n { return Err(bad()); }
        Ok(Clut { grid, out, data, linear: false })
    }

    /// Interpolation tetraedrique sur les trois dernieres entrees (voir `tetrahedron`), lineaire sur les precedentes (sur toutes si `linear`).
    fn eval(&self, x: &[f64], y: &mut [f64]) {
        let n = self.grid.len();
        let mut idx = [0usize; 8];
        let mut frac = [0f64; 8];
        let mut stride = [0usize; 8];
        let mut s = self.out;
        for k in (0..n).rev() {
            stride[k] = s;
            s *= self.grid[k];
        }
        for k in 0..n {
            let g = self.grid[k];
            if g < 2 { continue; }
            let p = x[k].clamp(0.0, 1.0) * (g - 1) as f64;
            let i = (p.floor() as usize).min(g - 2);
            idx[k] = i;
            frac[k] = p - i as f64;
        }
        for v in y.iter_mut().take(self.out) { *v = 0.0; }
        let lead = if self.linear { n } else { n.saturating_sub(3) };
        for corner in 0..(1usize << lead) {
            let mut w = 1.0;
            let mut off = 0;
            for k in 0..lead {
                let bit = (corner >> k) & 1;
                w *= if bit == 1 { frac[k] } else { 1.0 - frac[k] };
                off += (idx[k] + bit) * stride[k];
            }
            if w == 0.0 { continue; }
            let mut f = [0f64; 3];
            f[..n - lead].copy_from_slice(&frac[lead..n]);
            for (tw, bits) in tetrahedron(f) {
                if tw == 0.0 { continue; }
                let at = off + (lead..n).map(|k| (idx[k] + bits[k - lead]) * stride[k]).sum::<usize>();
                for o in 0..self.out { y[o] += w * tw * self.data[at + o]; }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Stage {
    Curves(Vec<Curve>),
    /// 3 x 3 puis decalages
    Matrix([f64; 12]),
    Clut(Clut),
}

/// Encodage de l'espace de connexion en entree / sortie d'une table.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PcsCoding {
    /// Lab de `mft2` (ICC v2, 16 bits : L = 100 vaut 0xFF00)
    Lab16,
    /// Lab de `mft1`, `mAB `, `mBA ` (L = 100 vaut 1, a et b = -128..127 sur 0..1)
    Lab,
    /// XYZ en u1Fixed15 (1,0 vaut 0x8000)
    Xyz,
}

/// Table de conversion d'un profil (A2B : couleur du peripherique -> PCS, B2A : PCS -> peripherique).
#[derive(Clone, Debug)]
struct Pipeline {
    inp: usize,
    out: usize,
    stages: Vec<Stage>,
    pcs: PcsCoding,
}

impl Pipeline {
    fn eval(&self, x: &[f64]) -> [f64; 8] {
        let mut a = [0f64; 8];
        let mut b = [0f64; 8];
        a[..self.inp].copy_from_slice(&x[..self.inp]);
        for st in &self.stages {
            match st {
                Stage::Curves(cs) => { for (i, c) in cs.iter().enumerate() { a[i] = c.eval(a[i]); } }
                Stage::Matrix(m) => {
                    for i in 0..3 { b[i] = m[i * 3] * a[0] + m[i * 3 + 1] * a[1] + m[i * 3 + 2] * a[2] + m[9 + i]; }
                    a[..3].copy_from_slice(&b[..3]);
                }
                Stage::Clut(c) => { c.eval(&a[..c.grid.len()], &mut b); a = b; }
            }
        }
        for v in a.iter_mut().take(self.out) { *v = v.clamp(0.0, 1.0); }
        a
    }
}

fn curve_at(d: &[u8], o: usize) -> Result<(Curve, usize), String> {
    match &sig(d, o)? {
        b"curv" => {
            let n = be32(d, o + 8)? as usize;
            let c = match n {
                0 => Curve::Table(vec![]),
                1 => Curve::Gamma(be16(d, o + 12)? as f64 / 256.0),
                _ => Curve::Table((0..n).map(|i| be16(d, o + 12 + 2 * i).map(|v| v as f64 / 65535.0)).collect::<Result<_, _>>()?),
            };
            Ok((c, 12 + 2 * n))
        }
        b"para" => {
            let kind = be16(d, o + 8)?;
            let np = [1, 3, 4, 5, 7].get(kind as usize).copied().ok_or_else(bad)?;
            let mut p = [0.0; 7];
            for (i, v) in p.iter_mut().enumerate().take(np) { *v = s15(d, o + 12 + 4 * i)?; }
            Ok((Curve::Para(kind, p), 12 + 4 * np))
        }
        _ => Err(bad()),
    }
}

/// `n` courbes consecutives (chacune alignee sur 4 octets) a partir de `o`.
fn curves_at(d: &[u8], mut o: usize, n: usize) -> Result<Vec<Curve>, String> {
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        let (c, len) = curve_at(d, o)?;
        v.push(c);
        o += (len + 3) & !3;
    }
    Ok(v)
}

fn is_identity(m: &[f64; 12]) -> bool {
    (0..9).all(|i| (m[i] - if i % 4 == 0 { 1.0 } else { 0.0 }).abs() < 1e-6) && m[9..].iter().all(|v| v.abs() < 1e-6)
}

/// Table d'un profil (voir `read_pipeline`), avec l'interpolation qui convient a son entree.
fn pipeline_at(d: &[u8], pcs_in: bool, xyz: bool) -> Result<Pipeline, String> {
    let mut p = read_pipeline(d, pcs_in, xyz)?;
    for s in &mut p.stages { if let Stage::Clut(c) = s { c.linear = pcs_in && !xyz; } }
    Ok(p)
}

/// Lit une table `mft1`, `mft2`, `mAB ` ou `mBA ` ; `pcs_in` : l'entree est l'espace de connexion (table B2A), `xyz` : ce PCS est XYZ.
fn read_pipeline(d: &[u8], pcs_in: bool, xyz: bool) -> Result<Pipeline, String> {
    let kind = sig(d, 0)?;
    let (inp, out) = (u8_at(d, 8)? as usize, u8_at(d, 9)? as usize);
    if !(1..=8).contains(&inp) || !(1..=8).contains(&out) { return Err(bad()); }
    let mut stages = vec![];
    match &kind {
        b"mft1" | b"mft2" => {
            let wide = &kind == b"mft2";
            let g = u8_at(d, 10)? as usize;
            let mut m = [0.0; 12];
            for (i, v) in m.iter_mut().enumerate().take(9) { *v = s15(d, 12 + 4 * i)?; }
            let (n_in, n_out, mut pos) = if wide { (be16(d, 48)? as usize, be16(d, 50)? as usize, 52) } else { (256, 256, 48) };
            let (bytes, max) = if wide { (2, 65535.0) } else { (1, 255.0) };
            let mut read = |count: usize| -> Result<Vec<f64>, String> {
                let v = (0..count).map(|i| if wide { be16(d, pos + 2 * i).map(|x| x as f64 / max) } else { u8_at(d, pos + i).map(|x| x as f64 / max) }).collect::<Result<Vec<_>, _>>()?;
                pos += count * bytes;
                Ok(v)
            };
            // la matrice ne sert que si l'entree est XYZ
            if pcs_in && xyz && !is_identity(&m) { stages.push(Stage::Matrix(m)); }
            let ins = (0..inp).map(|_| read(n_in).map(Curve::Table)).collect::<Result<Vec<_>, _>>()?;
            let clut = read(g.checked_pow(inp as u32).ok_or_else(bad)? * out)?;
            let outs = (0..out).map(|_| read(n_out).map(Curve::Table)).collect::<Result<Vec<_>, _>>()?;
            stages.push(Stage::Curves(ins));
            stages.push(Stage::Clut(Clut::new(vec![g; inp], out, clut)?));
            stages.push(Stage::Curves(outs));
            let pcs = if xyz { PcsCoding::Xyz } else if wide { PcsCoding::Lab16 } else { PcsCoding::Lab };
            Ok(Pipeline { inp, out, stages, pcs })
        }
        b"mAB " | b"mBA " => {
            let a2b = &kind == b"mAB ";
            let (ob, om, oc, ocl, oa) = (be32(d, 12)? as usize, be32(d, 16)? as usize, be32(d, 20)? as usize, be32(d, 24)? as usize, be32(d, 28)? as usize);
            if ob == 0 { return Err(bad()); }
            // courbes B : du cote du PCS ; courbes A : du cote du peripherique
            let (pcs_n, dev_n) = if a2b { (out, inp) } else { (inp, out) };
            let b = Stage::Curves(curves_at(d, ob, pcs_n)?);
            let matrix = if om != 0 && pcs_n == 3 {
                let mut m = [0.0; 12];
                for (i, v) in m.iter_mut().enumerate() { *v = s15(d, om + 4 * i)?; }
                Some(Stage::Matrix(m))
            } else { None };
            let mcurves = if oc != 0 { Some(Stage::Curves(curves_at(d, oc, pcs_n)?)) } else { None };
            let clut = if ocl != 0 {
                let grid: Vec<usize> = (0..inp).map(|k| u8_at(d, ocl + k).map(|g| g as usize)).collect::<Result<_, _>>()?;
                let prec = u8_at(d, ocl + 16)?;
                let n = grid.iter().product::<usize>() * out;
                let data = (0..n).map(|i| match prec {
                    1 => u8_at(d, ocl + 20 + i).map(|v| v as f64 / 255.0),
                    2 => be16(d, ocl + 20 + 2 * i).map(|v| v as f64 / 65535.0),
                    _ => Err(bad()),
                }).collect::<Result<Vec<_>, _>>()?;
                Some(Stage::Clut(Clut::new(grid, out, data)?))
            } else { None };
            let acurves = if oa != 0 { Some(Stage::Curves(curves_at(d, oa, dev_n)?)) } else { None };
            if inp != out && clut.is_none() { return Err(bad()); }
            if a2b {
                stages.extend(acurves);
                stages.extend(clut);
                stages.extend(mcurves);
                stages.extend(matrix);
                stages.push(b);
            } else {
                stages.push(b);
                stages.extend(matrix);
                stages.extend(mcurves);
                stages.extend(clut);
                stages.extend(acurves);
            }
            Ok(Pipeline { inp, out, stages, pcs: if xyz { PcsCoding::Xyz } else { PcsCoding::Lab } })
        }
        _ => Err(tr("Unsupported ICC table type (expected mft1, mft2, mAB or mBA)").to_string()),
    }
}

// ------------------------------------------------------------------ profil
/// Profil ICC lu (CMJN, sortie).
#[derive(Clone, Debug)]
pub struct Profile {
    /// octets du fichier (incorpores tels quels dans le PDF et le TIFF)
    pub bytes: Vec<u8>,
    pub description: String,
    /// espace de couleur du peripherique (« CMYK », « RGB »...)
    pub space: [u8; 4],
    b2a: [Option<Pipeline>; 3],
    a2b: [Option<Pipeline>; 3],
}

impl Profile {
    pub fn parse(bytes: Vec<u8>) -> Result<Profile, String> {
        let d = &bytes;
        if d.len() < 132 || &d[36..40] != b"acsp" { return Err(tr("Not an ICC profile").to_string()); }
        let space = sig(d, 16)?;
        let pcs = sig(d, 20)?;
        let xyz = match &pcs { b"XYZ " => true, b"Lab " => false, _ => return Err(tr("Unsupported ICC profile connection space").to_string()) };
        let n = be32(d, 128)? as usize;
        if n > 1000 { return Err(bad()); }
        let mut description = String::new();
        let mut b2a: [Option<Pipeline>; 3] = [None, None, None];
        let mut a2b: [Option<Pipeline>; 3] = [None, None, None];
        let mut errors = vec![];
        for i in 0..n {
            let e = 132 + 12 * i;
            let (tag, off, len) = (sig(d, e)?, be32(d, e + 4)? as usize, be32(d, e + 8)? as usize);
            let Some(body) = d.get(off..off.saturating_add(len)) else { return Err(bad()) };
            match &tag {
                b"desc" => description = text_of(body).unwrap_or_default(),
                b"B2A0" | b"B2A1" | b"B2A2" => match pipeline_at(body, true, xyz) {
                    Ok(p) => b2a[(tag[3] - b'0') as usize] = Some(p),
                    Err(e) => errors.push(e),
                },
                b"A2B0" | b"A2B1" | b"A2B2" => match pipeline_at(body, false, xyz) {
                    Ok(p) => a2b[(tag[3] - b'0') as usize] = Some(p),
                    Err(e) => errors.push(e),
                },
                _ => {}
            }
        }
        let chans = match &space { b"CMYK" => 4, b"RGB " => 3, b"GRAY" => 1, _ => 0 };
        // une table qui ne colle pas a l'espace du profil est ecartee
        for p in b2a.iter_mut() { if p.as_ref().is_some_and(|p| p.inp != 3 || p.out != chans) { *p = None; } }
        for p in a2b.iter_mut() { if p.as_ref().is_some_and(|p| p.out != 3 || p.inp != chans) { *p = None; } }
        if chans == 4 && b2a.iter().all(Option::is_none) {
            return Err(errors.into_iter().next().unwrap_or_else(|| tr("The ICC profile has no conversion table towards CMYK").to_string()));
        }
        Ok(Profile { bytes, description: description.trim().to_string(), space, b2a, a2b })
    }

    pub fn is_cmyk(&self) -> bool { &self.space == b"CMYK" }

    /// Nom court du profil : sa description, ou « profil ICC ».
    pub fn name(&self) -> String { if self.description.is_empty() { tr("ICC profile").to_string() } else { self.description.clone() } }

    /// Table PCS -> CMJN de l'intention demandee (a defaut : perceptuelle, puis la premiere presente).
    fn to_device(&self, intent: Intent) -> Option<&Pipeline> {
        self.b2a[intent.index()].as_ref().or(self.b2a[0].as_ref()).or_else(|| self.b2a.iter().flatten().next())
    }

    /// Table CMJN -> PCS pour l'epreuvage : colorimetrique relative de preference (ce qui sera vraiment imprime).
    fn to_pcs(&self) -> Option<&Pipeline> {
        self.a2b[1].as_ref().or(self.a2b[0].as_ref()).or_else(|| self.a2b.iter().flatten().next())
    }

    /// Version majeure du format ICC (2 ou 4).
    pub fn version(&self) -> u8 { self.bytes[8] }

    /// Clarte L* rendue par l'imprimeur quand on demande le gris de clarte `l` avec la table `fwd`.
    fn printed(fwd: &Pipeline, back: &Pipeline, l: f64) -> f64 {
        let k = fwd.eval(&encode_pcs(lab_to_xyz([l, 0.0, 0.0]), fwd.pcs));
        let v = back.eval(&k[..4]);
        xyz_to_lab(decode_pcs([v[0], v[1], v[2]], back.pcs))[0]
    }

    /// Clarte du point noir de la table de l'intention : ce qui est plus sombre y sort uniforme, il faut donc y remonter le noir de
    /// l'image. 0 pour une table qui comprime deja les ombres (perceptuelle habituelle). Methode publiee par Adobe : courbe des gris
    /// demandes et obtenus, prolongee depuis les ombres par une parabole.
    fn black_point(&self, intent: Intent) -> f64 {
        // v4 : le noir de l'intention perceptuelle est fixe par la norme
        if intent == Intent::Perceptual && self.version() >= 4 && self.b2a[0].is_some() { return xyz_to_lab([0.00336, 0.003_473_1, 0.00287])[0]; }
        let (Some(fwd), Some(back)) = (self.to_device(intent), self.to_pcs()) else { return 0.0 };
        let relative = intent == Intent::Relative;
        let asked: Vec<f64> = (0..256).map(|i| i as f64 * 100.0 / 255.0).collect();
        let mut got: Vec<f64> = asked.iter().map(|&l| Self::printed(fwd, back, l)).collect();
        for i in (0..255).rev() { got[i] = got[i].min(got[i + 1]); }
        let (lo, hi) = (got[0], got[255]);
        if hi - lo < 1.0 { return 0.0; }
        // table exacte hors des ombres : le noir est celui que donne la table perceptuelle
        if relative && asked.iter().zip(&got).all(|(a, g)| *a <= lo + 0.2 * (hi - lo) || (a - g).abs() < 4.0) {
            return self.to_device(Intent::Perceptual).map_or(lo, |p| Self::printed(p, back, 0.0)).clamp(0.0, 50.0);
        }
        let range = if relative { 0.1..0.5 } else { 0.03..0.25 };
        let pts: Vec<(f64, f64)> = asked.iter().zip(&got).map(|(a, g)| (*a, (g - lo) / (hi - lo))).filter(|p| range.contains(&p.1)).collect();
        foot(&pts).clamp(0.0, 50.0)
    }

    /// Conversion d'une couleur sRGB (0..1) en encres, avec compensation du point noir : l'echelle des clartes de l'image est ramenee
    /// entre le noir de l'imprimeur et le papier, sans quoi toutes les ombres plus sombres que ce noir seraient bouchees.
    fn inks(&self, intent: Intent) -> Option<impl Fn([f64; 3]) -> [f64; 4] + '_> {
        let fwd = self.to_device(intent)?;
        let y = lab_to_xyz([self.black_point(intent), 0.0, 0.0])[1];
        Some(move |rgb: [f64; 3]| {
            let xyz = rgb_to_xyz(rgb);
            let v = fwd.eval(&encode_pcs([0, 1, 2].map(|i| xyz[i] * (1.0 - y) + D50[i] * y), fwd.pcs));
            [v[0], v[1], v[2], v[3]]
        })
    }

    /// Peut servir a l'epreuvage a l'ecran (table CMJN -> PCS presente).
    pub fn can_proof(&self) -> bool { self.to_pcs().is_some() }
}

/// Abscisse ou la parabole ajustee aux points (moindres carres) coupe zero ; 0 si elle ne le fait pas.
fn foot(pts: &[(f64, f64)]) -> f64 {
    if pts.len() < 3 { return 0.0; }
    // equations normales : m * (a, b, c) = v, pour y = a x^2 + b x + c
    let (mut m, mut v) = ([[0.0; 3]; 3], [0.0; 3]);
    for &(x, y) in pts {
        let p = [x * x, x, 1.0];
        for i in 0..3 {
            v[i] += p[i] * y;
            for j in 0..3 { m[i][j] += p[i] * p[j]; }
        }
    }
    let r = inv3(&m);
    let [a, b, c] = [0, 1, 2].map(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2]);
    let x = if a.abs() < 1e-10 { -c / b } else { (-b + (b * b - 4.0 * a * c).max(0.0).sqrt()) / (2.0 * a) };
    if x.is_finite() { x } else { 0.0 }
}

/// Texte d'une balise `desc` (ICC v2) ou `mluc` (v4, premier enregistrement).
fn text_of(b: &[u8]) -> Option<String> {
    match b.get(0..4)? {
        b"desc" => {
            let n = be32(b, 8).ok()? as usize;
            let s = b.get(12..12 + n)?;
            Some(String::from_utf8_lossy(s).trim_end_matches('\0').to_string())
        }
        b"mluc" => {
            if be32(b, 8).ok()? == 0 { return None; }
            let (len, off) = (be32(b, 20).ok()? as usize, be32(b, 24).ok()? as usize);
            let s = b.get(off..off + len)?;
            let u: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            Some(String::from_utf16_lossy(&u).trim_end_matches('\0').to_string())
        }
        b"text" => Some(String::from_utf8_lossy(b.get(8..)?).trim_end_matches('\0').to_string()),
        _ => None,
    }
}

/// Lit un profil CMJN (fichier .icc / .icm).
pub fn load_cmyk(path: &Path) -> Result<Profile, String> {
    let bytes = std::fs::read(path).map_err(|e| crate::trf!("Cannot read the color profile {}: {}", path.display(), e))?;
    let p = Profile::parse(bytes).map_err(|e| format!("{}: {}", path.display(), e))?;
    if !p.is_cmyk() { return Err(crate::trf!("{} is not a CMYK profile", path.display())); }
    Ok(p)
}

// ------------------------------------------------------------------ espaces de couleur
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];
/// sRGB lineaire -> XYZ D50 (adaptation de Bradford, matrice du profil sRGB de l'ICC)
const SRGB_TO_XYZ: [[f64; 3]; 3] = [[0.436_074_7, 0.385_064_9, 0.143_080_4], [0.222_504_5, 0.716_878_6, 0.060_616_9], [0.013_932_2, 0.097_104_5, 0.714_173_3]];

fn srgb_lin(v: f64) -> f64 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
fn srgb_enc(v: f64) -> f64 { let v = v.clamp(0.0, 1.0); if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 } }

fn inv3(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let (a, b) = ((j + 1) % 3, (j + 2) % 3);
            let (c, d) = ((i + 1) % 3, (i + 2) % 3);
            r[i][j] = (m[a][c] * m[b][d] - m[a][d] * m[b][c]) / det;
        }
    }
    r
}

fn rgb_to_xyz(rgb: [f64; 3]) -> [f64; 3] {
    let l = rgb.map(srgb_lin);
    let m = &SRGB_TO_XYZ;
    [0, 1, 2].map(|i| m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2])
}

fn xyz_to_rgb(xyz: [f64; 3]) -> [f64; 3] {
    let m = inv3(&SRGB_TO_XYZ);
    [0, 1, 2].map(|i| srgb_enc(m[i][0] * xyz[0] + m[i][1] * xyz[1] + m[i][2] * xyz[2]))
}

fn xyz_to_lab(xyz: [f64; 3]) -> [f64; 3] {
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let (fx, fy, fz) = (f(xyz[0] / D50[0]), f(xyz[1] / D50[1]), f(xyz[2] / D50[2]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lab_to_xyz(lab: [f64; 3]) -> [f64; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let (fx, fz) = (fy + lab[1] / 500.0, fy - lab[2] / 200.0);
    let g = |f: f64| if f.powi(3) > 216.0 / 24389.0 { f.powi(3) } else { (116.0 * f - 16.0) * 27.0 / 24389.0 };
    [g(fx) * D50[0], g(fy) * D50[1], g(fz) * D50[2]]
}

/// XYZ D50 -> entree normalisee (0..1) d'une table selon son encodage.
fn encode_pcs(xyz: [f64; 3], c: PcsCoding) -> [f64; 3] {
    match c {
        PcsCoding::Xyz => xyz.map(|v| v * 32768.0 / 65535.0),
        PcsCoding::Lab | PcsCoding::Lab16 => {
            let [l, a, b] = xyz_to_lab(xyz);
            if c == PcsCoding::Lab16 { [l / 100.0 * 65280.0 / 65535.0, (a + 128.0) * 256.0 / 65535.0, (b + 128.0) * 256.0 / 65535.0] }
            else { [l / 100.0, (a + 128.0) / 255.0, (b + 128.0) / 255.0] }
        }
    }
}

fn decode_pcs(v: [f64; 3], c: PcsCoding) -> [f64; 3] {
    match c {
        PcsCoding::Xyz => v.map(|x| x * 65535.0 / 32768.0),
        PcsCoding::Lab16 => lab_to_xyz([v[0] * 65535.0 / 65280.0 * 100.0, v[1] * 65535.0 / 256.0 - 128.0, v[2] * 65535.0 / 256.0 - 128.0]),
        PcsCoding::Lab => lab_to_xyz([v[0] * 100.0, v[1] * 255.0 - 128.0, v[2] * 255.0 - 128.0]),
    }
}

/// Conversion sans profil (approchee) : retrait du gris commun remplace par du noir.
fn naive_cmyk(rgb: [f64; 3]) -> [f64; 4] {
    let (c, m, y) = (1.0 - rgb[0], 1.0 - rgb[1], 1.0 - rgb[2]);
    let k = c.min(m).min(y);
    if k >= 1.0 { return [0.0, 0.0, 0.0, 1.0]; }
    [(c - k) / (1.0 - k), (m - k) / (1.0 - k), (y - k) / (1.0 - k), k]
}

// ------------------------------------------------------------------ conversions precalculees
const GRID: usize = 33;

/// Grille RVB (GRID^3 points) -> `N` valeurs, interpolation tetraedrique.
struct RgbLut<const N: usize> {
    data: Vec<[f32; N]>,
}

impl<const N: usize> RgbLut<N> {
    fn build(f: impl Fn([f64; 3]) -> [f64; N]) -> Self {
        let mut data = Vec::with_capacity(GRID * GRID * GRID);
        let s = (GRID - 1) as f64;
        for r in 0..GRID { for g in 0..GRID { for b in 0..GRID {
            data.push(f([r as f64 / s, g as f64 / s, b as f64 / s]).map(|v| v as f32));
        } } }
        RgbLut { data }
    }

    fn eval(&self, rgb: [u8; 3]) -> [f32; N] {
        let s = (GRID - 1) as f64 / 255.0;
        let mut i = [0usize; 3];
        let mut f = [0f64; 3];
        for k in 0..3 {
            let p = rgb[k] as f64 * s;
            i[k] = (p as usize).min(GRID - 2);
            f[k] = p - i[k] as f64;
        }
        let mut out = [0f32; N];
        for (w, [dr, dg, db]) in tetrahedron(f) {
            if w == 0.0 { continue; }
            let v = &self.data[((i[0] + dr) * GRID + i[1] + dg) * GRID + i[2] + db];
            for n in 0..N { out[n] += w as f32 * v[n]; }
        }
        out
    }
}

/// Conversion sRGB -> CMJN de l'export (profil de l'imprimeur, ou approchee sans profil).
pub struct CmykTransform {
    profile: Option<Arc<Profile>>,
    pub intent: Intent,
    lut: RgbLut<4>,
}

impl CmykTransform {
    pub fn new(profile: Option<Arc<Profile>>, intent: Intent) -> CmykTransform {
        let lut = match profile.as_deref().and_then(|p| p.inks(intent)) {
            Some(f) => RgbLut::build(f),
            None => RgbLut::build(naive_cmyk),
        };
        CmykTransform { profile, intent, lut }
    }

    pub fn profile(&self) -> Option<&Profile> { self.profile.as_deref() }

    /// Encres (0..255 = 0..100 %) d'une couleur sRGB.
    pub fn convert(&self, rgb: [u8; 3]) -> [u8; 4] { self.lut.eval(rgb).map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8) }

    /// Image CMJN entrelacee (4 octets par pixel), transparence posee sur du blanc (papier).
    pub fn image(&self, img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::with_capacity(img.data.len());
        let mut last: Option<([u8; 4], [u8; 4])> = None;
        for px in img.data.chunks_exact(4) {
            let p = [px[0], px[1], px[2], px[3]];
            let c = match last {
                Some((q, c)) if q == p => c,
                _ => {
                    let c = self.convert(over_white(p));
                    last = Some((p, c));
                    c
                }
            };
            out.extend_from_slice(&c);
        }
        out
    }
}

/// Pixel RVBA pose sur du blanc.
pub fn over_white(p: [u8; 4]) -> [u8; 3] {
    let a = p[3] as u32;
    [0, 1, 2].map(|c| ((p[c] as u32 * a + 255 * (255 - a) + 127) / 255) as u8)
}

/// Epreuvage a l'ecran : sRGB -> CMJN (intention choisie) -> sRGB (colorimetrique relative), pour voir a l'avance les couleurs que
/// l'imprimeur ne pourra pas reproduire.
pub struct Proof {
    lut: RgbLut<3>,
}

impl Proof {
    /// `None` si le profil n'a pas de table CMJN -> PCS.
    pub fn new(t: &CmykTransform) -> Option<Proof> {
        let p = t.profile()?;
        let back = p.to_pcs()?;
        let inks = p.inks(t.intent)?;
        Some(Proof {
            lut: RgbLut::build(|rgb| {
                let v = back.eval(&inks(rgb));
                xyz_to_rgb(decode_pcs([v[0], v[1], v[2]], back.pcs))
            }),
        })
    }

    pub fn rgb(&self, rgb: [u8; 3]) -> [u8; 3] { self.lut.eval(rgb).map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8) }

    /// Applique l'epreuvage a une image (transparence gardee).
    pub fn apply(&self, img: &mut RgbaImage) {
        let mut last: Option<([u8; 3], [u8; 3])> = None;
        for px in img.data.chunks_exact_mut(4) {
            let p = [px[0], px[1], px[2]];
            let q = match last {
                Some((a, b)) if a == p => b,
                _ => { let b = self.rgb(p); last = Some((p, b)); b }
            };
            px[..3].copy_from_slice(&q);
        }
    }
}

// ------------------------------------------------------------------ profil sRGB genere
/// Profil ICC v2 « sRGB » (matrice et courbes), incorpore aux exports RVB pour que l'imprimeur sache interpreter les couleurs.
pub fn srgb_profile() -> &'static [u8] {
    static P: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    P.get_or_init(build_srgb_profile)
}

fn build_srgb_profile() -> Vec<u8> {
    fn xyz(v: [f64; 3]) -> Vec<u8> {
        let mut o = b"XYZ \0\0\0\0".to_vec();
        for x in v { o.extend_from_slice(&((x * 65536.0).round() as i32).to_be_bytes()); }
        o
    }
    let name = "sRGB IEC61966-2.1 (bdauthor)";
    let mut desc = b"desc\0\0\0\0".to_vec();
    desc.extend_from_slice(&(name.len() as u32 + 1).to_be_bytes());
    desc.extend_from_slice(name.as_bytes());
    desc.push(0);
    desc.extend_from_slice(&[0; 4 + 4 + 2 + 1 + 67]);
    let mut cprt = b"text\0\0\0\0".to_vec();
    cprt.extend_from_slice(b"No copyright, use freely\0");
    let mut trc = b"curv\0\0\0\0".to_vec();
    let n = 1024u32;
    trc.extend_from_slice(&n.to_be_bytes());
    for i in 0..n { trc.extend_from_slice(&((srgb_lin(i as f64 / (n - 1) as f64) * 65535.0).round() as u16).to_be_bytes()); }
    let m = &SRGB_TO_XYZ;
    let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"desc", desc), (b"cprt", cprt), (b"wtpt", xyz(D50)),
        (b"rXYZ", xyz([m[0][0], m[1][0], m[2][0]])), (b"gXYZ", xyz([m[0][1], m[1][1], m[2][1]])), (b"bXYZ", xyz([m[0][2], m[1][2], m[2][2]])),
        (b"rTRC", trc.clone()), (b"gTRC", trc.clone()), (b"bTRC", trc),
    ];
    let mut body = Vec::new();
    let mut table = Vec::new();
    let start = 128 + 4 + 12 * tags.len();
    for (s, data) in &tags {
        while body.len() % 4 != 0 { body.push(0); }
        table.extend_from_slice(*s);
        table.extend_from_slice(&((start + body.len()) as u32).to_be_bytes());
        table.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
    }
    while body.len() % 4 != 0 { body.push(0); }
    let size = start + body.len();
    let mut h = vec![0u8; 128];
    h[0..4].copy_from_slice(&(size as u32).to_be_bytes());
    h[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    h[12..16].copy_from_slice(b"mntr");
    h[16..20].copy_from_slice(b"RGB ");
    h[20..24].copy_from_slice(b"XYZ ");
    h[24..36].copy_from_slice(&[0x07, 0xEA, 0, 11, 0, 29, 0, 0, 0, 0, 0, 0]); // 2026-11-29
    h[36..40].copy_from_slice(b"acsp");
    for (i, v) in D50.iter().enumerate() { h[68 + 4 * i..72 + 4 * i].copy_from_slice(&((v * 65536.0).round() as i32).to_be_bytes()); }
    let mut out = h;
    out.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_spaces_round_trip() {
        for rgb in [[1.0, 1.0, 1.0], [0.2, 0.5, 0.8], [1.0, 0.0, 0.0]] {
            let back = xyz_to_rgb(lab_to_xyz(xyz_to_lab(rgb_to_xyz(rgb))));
            for k in 0..3 { assert!((back[k] - rgb[k]).abs() < 1e-6, "{rgb:?} -> {back:?}"); }
        }
        let w = xyz_to_lab(rgb_to_xyz([1.0, 1.0, 1.0]));
        assert!((w[0] - 100.0).abs() < 0.01 && w[1].abs() < 0.05 && w[2].abs() < 0.05, "{w:?}");
        for c in [PcsCoding::Lab, PcsCoding::Lab16, PcsCoding::Xyz] {
            let x = [0.3, 0.4, 0.2];
            let y = decode_pcs(encode_pcs(x, c), c);
            for k in 0..3 { assert!((x[k] - y[k]).abs() < 1e-9); }
        }
    }

    #[test]
    fn clut_interpolates() {
        // table 2 x 2 : f(x, y) = x + 2y sur 0..1 (sortie mise a l'echelle 1/3)
        let c = Clut::new(vec![2, 2], 1, vec![0.0, 2.0 / 3.0, 1.0 / 3.0, 1.0]).unwrap();
        let mut y = [0.0; 8];
        c.eval(&[0.5, 0.25], &mut y);
        assert!((y[0] - (0.5 + 0.5) / 3.0).abs() < 1e-12, "{}", y[0]);
    }
}
