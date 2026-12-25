//! Couleurs d'impression : profils ICC CMJN (tables mft2 et mBA/mAB), conversion, epreuvage, PDF/X-1a, TIFF CMJN, PNG sRGB.
use bdauthor_core::cover::*;
use bdauthor_core::deflate::zlib_decompress_fixed;
use bdauthor_core::icc::{self, ColorOut, CmykTransform, Intent, PrintColor, Profile, Proof};
use bdauthor_core::model::ProjectModel;
use bdauthor_core::palette::RgbaImage;
use std::path::Path;
use std::sync::Arc;

// ---- espaces de couleur (reference independante du module)
const M: [[f64; 3]; 3] = [[0.4360747, 0.3850649, 0.1430804], [0.2225045, 0.7168786, 0.0606169], [0.0139322, 0.0971045, 0.7141733]];
const W: [f64; 3] = [0.9642, 1.0, 0.8249];
fn lin(v: f64) -> f64 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
fn enc(v: f64) -> f64 { let v = v.clamp(0.0, 1.0); if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 } }
fn rgb_xyz(c: [f64; 3]) -> [f64; 3] { let l = c.map(lin); [0, 1, 2].map(|i| M[i][0] * l[0] + M[i][1] * l[1] + M[i][2] * l[2]) }
fn xyz_rgb(x: [f64; 3]) -> [f64; 3] {
    // inverse par Cramer
    let m = M;
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let col = |k: usize| { let mut a = m; for i in 0..3 { a[i][k] = x[i]; } a };
    let d3 = |a: [[f64; 3]; 3]| a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0]) + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    [0, 1, 2].map(|k| enc(d3(col(k)) / det))
}
/// Lab -> CMJN de l'imprimeur synthetique ; pres du noir, la chroma (imaginaire a L = 0) est ramenee a zero comme dans un vrai profil
fn lab_cmyk(l: [f64; 3]) -> Vec<f64> {
    let s = (l[0] / 10.0).clamp(0.0, 1.0);
    to_cmyk(xyz_rgb(lab_xyz([l[0], l[1] * s, l[2] * s])).map(|v| v.clamp(0.0, 1.0))).to_vec()
}
fn lab_xyz(l: [f64; 3]) -> [f64; 3] {
    let fy = (l[0] + 16.0) / 116.0;
    let (fx, fz) = (fy + l[1] / 500.0, fy - l[2] / 200.0);
    let g = |f: f64| if f.powi(3) > 216.0 / 24389.0 { f.powi(3) } else { (116.0 * f - 16.0) * 27.0 / 24389.0 };
    [g(fx) * W[0], g(fy) * W[1], g(fz) * W[2]]
}
fn xyz_lab(x: [f64; 3]) -> [f64; 3] {
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let (a, b, c) = (f(x[0] / W[0]), f(x[1] / W[1]), f(x[2] / W[2]));
    [116.0 * b - 16.0, 500.0 * (a - b), 200.0 * (b - c)]
}
/// « imprimante » synthetique : CMJN simple
fn to_cmyk(rgb: [f64; 3]) -> [f64; 4] {
    let (c, m, y) = (1.0 - rgb[0], 1.0 - rgb[1], 1.0 - rgb[2]);
    let k = c.min(m).min(y);
    if k >= 1.0 - 1e-3 { return [0.0, 0.0, 0.0, 1.0]; }
    [(c - k) / (1.0 - k), (m - k) / (1.0 - k), (y - k) / (1.0 - k), k]
}
fn from_cmyk(v: [f64; 4]) -> [f64; 3] { [0, 1, 2].map(|i| (1.0 - v[i]) * (1.0 - v[3])) }

// ---- fabrication de profils
fn be16(o: &mut Vec<u8>, v: f64) { o.extend_from_slice(&((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_be_bytes()); }
fn identity_matrix(o: &mut Vec<u8>) { for i in 0..9 { o.extend_from_slice(&(if i % 4 == 0 { 65536i32 } else { 0 }).to_be_bytes()); } }

/// Table mft2 : `inp` entrees, `out` sorties, grille `g`, courbes identite ; `f` : point de grille (0..1) -> sorties (0..1).
fn mft2(inp: usize, out: usize, g: usize, f: &dyn Fn(&[f64]) -> Vec<f64>) -> Vec<u8> {
    let mut o = b"mft2\0\0\0\0".to_vec();
    o.extend_from_slice(&[inp as u8, out as u8, g as u8, 0]);
    identity_matrix(&mut o);
    o.extend_from_slice(&2u16.to_be_bytes());
    o.extend_from_slice(&2u16.to_be_bytes());
    for _ in 0..inp { be16(&mut o, 0.0); be16(&mut o, 1.0); }
    let n = g.pow(inp as u32);
    for idx in 0..n {
        let mut x = vec![0.0; inp];
        let mut r = idx;
        for k in (0..inp).rev() { x[k] = (r % g) as f64 / (g - 1) as f64; r /= g; }
        for v in f(&x) { be16(&mut o, v); }
    }
    for _ in 0..out { be16(&mut o, 0.0); be16(&mut o, 1.0); }
    o
}

/// Table mBA (v4) : courbes B identite (curv vide), grille `g` 16 bits, courbes A en gamma 1.
fn mba(inp: usize, out: usize, g: usize, f: &dyn Fn(&[f64]) -> Vec<f64>, a2b: bool) -> Vec<u8> {
    let curv_id = b"curv\0\0\0\0\0\0\0\0".to_vec();
    let para_lin = { let mut p = b"para\0\0\0\0\0\0\0\0".to_vec(); p.extend_from_slice(&65536i32.to_be_bytes()); p };
    let (pcs_n, dev_n) = if a2b { (out, inp) } else { (inp, out) };
    let mut o = if a2b { b"mAB \0\0\0\0".to_vec() } else { b"mBA \0\0\0\0".to_vec() };
    o.extend_from_slice(&[inp as u8, out as u8, 0, 0]);
    o.extend_from_slice(&[0; 20]);
    let ob = o.len();
    for _ in 0..pcs_n { o.extend_from_slice(&curv_id); }
    let ocl = o.len();
    let mut grid = [0u8; 16];
    for k in 0..inp { grid[k] = g as u8; }
    o.extend_from_slice(&grid);
    o.extend_from_slice(&[2, 0, 0, 0]);
    let n = g.pow(inp as u32);
    for idx in 0..n {
        let mut x = vec![0.0; inp];
        let mut r = idx;
        for k in (0..inp).rev() { x[k] = (r % g) as f64 / (g - 1) as f64; r /= g; }
        for v in f(&x) { be16(&mut o, v); }
    }
    while o.len() % 4 != 0 { o.push(0); }
    let oa = o.len();
    for _ in 0..dev_n { o.extend_from_slice(&para_lin); }
    o[12..16].copy_from_slice(&(ob as u32).to_be_bytes());
    o[24..28].copy_from_slice(&(ocl as u32).to_be_bytes());
    o[28..32].copy_from_slice(&(oa as u32).to_be_bytes());
    o
}

fn profile(tags: Vec<(&[u8; 4], Vec<u8>)>, desc: &str) -> Vec<u8> {
    let mut d = b"desc\0\0\0\0".to_vec();
    d.extend_from_slice(&(desc.len() as u32 + 1).to_be_bytes());
    d.extend_from_slice(desc.as_bytes());
    d.extend_from_slice(&[0; 80]);
    let mut tags = tags;
    tags.insert(0, (b"desc", d));
    let start = 128 + 4 + 12 * tags.len();
    let (mut table, mut body) = (vec![], vec![]);
    for (s, data) in &tags {
        while body.len() % 4 != 0 { body.push(0); }
        table.extend_from_slice(*s);
        table.extend_from_slice(&((start + body.len()) as u32).to_be_bytes());
        table.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
    }
    let mut h = vec![0u8; 128];
    h[0..4].copy_from_slice(&((start + body.len()) as u32).to_be_bytes());
    h[8..12].copy_from_slice(&0x0220_0000u32.to_be_bytes());
    h[12..16].copy_from_slice(b"prtr");
    h[16..20].copy_from_slice(b"CMYK");
    h[20..24].copy_from_slice(b"Lab ");
    h[36..40].copy_from_slice(b"acsp");
    h.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    h.extend_from_slice(&table);
    h.extend_from_slice(&body);
    h
}

/// Profil v2 : Lab encode sur 16 bits (L = 100 -> 0xFF00, a = (a + 128) * 256)
fn v2_profile() -> Vec<u8> {
    let b2a = mft2(3, 4, 33, &|x| {
        let lab = [x[0] * 65535.0 / 65280.0 * 100.0, x[1] * 65535.0 / 256.0 - 128.0, x[2] * 65535.0 / 256.0 - 128.0];
        lab_cmyk(lab)
    });
    let a2b = mft2(4, 3, 9, &|x| {
        let lab = xyz_lab(rgb_xyz(from_cmyk([x[0], x[1], x[2], x[3]])));
        vec![lab[0] / 100.0 * 65280.0 / 65535.0, (lab[1] + 128.0) * 256.0 / 65535.0, (lab[2] + 128.0) * 256.0 / 65535.0]
    });
    profile(vec![(b"A2B0", a2b.clone()), (b"A2B1", a2b), (b"B2A0", b2a.clone()), (b"B2A1", b2a)], "Test CMYK v2")
}

/// Profil v4 : Lab normalise (L / 100, (a + 128) / 255)
fn v4_profile() -> Vec<u8> {
    let b2a = mba(3, 4, 33, &|x| lab_cmyk([x[0] * 100.0, x[1] * 255.0 - 128.0, x[2] * 255.0 - 128.0]), false);
    let a2b = mba(4, 3, 9, &|x| { let l = xyz_lab(rgb_xyz(from_cmyk([x[0], x[1], x[2], x[3]]))); vec![l[0] / 100.0, (l[1] + 128.0) / 255.0, (l[2] + 128.0) / 255.0] }, true);
    profile(vec![(b"A2B0", a2b), (b"B2A0", b2a)], "Test CMYK v4")
}

fn close(a: [u8; 4], b: [f64; 4], tol: f64) -> bool { (0..4).all(|i| (a[i] as f64 / 255.0 - b[i]).abs() <= tol) }

#[test]
fn cmyk_conversion_follows_the_profile() {
    for (bytes, name) in [(v2_profile(), "Test CMYK v2"), (v4_profile(), "Test CMYK v4")] {
        let p = Profile::parse(bytes).unwrap();
        assert!(p.is_cmyk() && p.can_proof());
        assert_eq!(p.name(), name);
        let t = CmykTransform::new(Some(Arc::new(p)), Intent::Perceptual);
        let w = t.convert([255, 255, 255]);
        assert!(w.iter().all(|&v| v <= 2), "{name} : papier {w:?}");
        let k = t.convert([0, 0, 0]);
        assert!(k[3] > 245 && k[0] < 10, "{name} : noir {k:?}");
        for rgb in [[200u8, 30, 40], [20, 120, 200], [128, 128, 128], [250, 220, 90]] {
            let want = to_cmyk(rgb.map(|v| v as f64 / 255.0));
            let got = t.convert(rgb);
            assert!(close(got, want, 0.05), "{name} {rgb:?} : {got:?} au lieu de {want:?}");
        }
        // epreuvage : un aller-retour dans la gamme rend la couleur
        let proof = Proof::new(&t).unwrap();
        for rgb in [[200u8, 30, 40], [20, 120, 200], [255, 255, 255]] {
            let back = proof.rgb(rgb);
            assert!((0..3).all(|i| (back[i] as i32 - rgb[i] as i32).abs() <= 8), "{name} {rgb:?} -> {back:?}");
        }
    }
}

/// Imprimeur dont le noir a la clarte L* = 20 : table colorimetrique exacte (tout ce qui est plus sombre y sort en noir plein), table
/// perceptuelle qui comprime deja les ombres.
#[test]
fn dark_tones_stay_distinct() {
    let y0 = lab_xyz([20.0, 0.0, 0.0])[1];
    let dec = |x: &[f64]| [x[0] * 65535.0 / 65280.0 * 100.0, x[1] * 65535.0 / 256.0 - 128.0, x[2] * 65535.0 / 256.0 - 128.0];
    let exact = mft2(3, 4, 33, &|x| {
        let v = lab_xyz(dec(x));
        to_cmyk(xyz_rgb([0, 1, 2].map(|i| (v[i] - W[i] * y0) / (1.0 - y0))).map(|v| v.clamp(0.0, 1.0))).to_vec()
    });
    let a2b = mft2(4, 3, 17, &|x| {
        let v = rgb_xyz(from_cmyk([x[0], x[1], x[2], x[3]]));
        let lab = xyz_lab([0, 1, 2].map(|i| v[i] * (1.0 - y0) + W[i] * y0));
        vec![lab[0] / 100.0 * 65280.0 / 65535.0, (lab[1] + 128.0) * 256.0 / 65535.0, (lab[2] + 128.0) * 256.0 / 65535.0]
    });
    let squeezed = mft2(3, 4, 33, &|x| lab_cmyk(dec(x)));
    let p = Arc::new(Profile::parse(profile(vec![(b"A2B0", a2b.clone()), (b"A2B1", a2b), (b"B2A0", squeezed), (b"B2A1", exact)], "Noir gris")).unwrap());
    for intent in Intent::ALL {
        let t = CmykTransform::new(Some(p.clone()), intent);
        let k: Vec<u8> = [0u8, 8, 16, 24, 32, 48, 64, 128, 255].iter().map(|&g| t.convert([g; 3])[3]).collect();
        assert!(k.windows(2).all(|w| w[0] > w[1]), "{intent:?} : ombres bouchees {k:?}");
        assert!(k[0] > 240 && k[8] < 3, "{intent:?} : {k:?}");
        // la table perceptuelle n'est pas comprimee une seconde fois
        if intent == Intent::Perceptual { for (g, k) in [(64u8, k[6]), (128, k[7])] { assert!((k as i32 - (255 - g as i32)).abs() < 8, "{g} -> {k}"); } }
    }
}

#[test]
fn greys_without_profile_use_black_only() {
    let t = CmykTransform::new(None, Intent::Perceptual);
    for g in 0..=255u8 { assert_eq!(t.convert([g; 3]), [0, 0, 0, 255 - g]); }
}

#[test]
fn rejects_bad_profiles() {
    assert!(Profile::parse(vec![0; 50]).is_err());
    let mut rgb = v2_profile();
    rgb[16..20].copy_from_slice(b"RGB ");
    // un profil RVB n'est pas accepte comme profil d'impression
    let dir = std::env::temp_dir().join("bd_icc_test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("rgb.icc"), &rgb).unwrap();
    assert!(icc::load_cmyk(&dir.join("rgb.icc")).is_err());
    assert!(icc::load_cmyk(&dir.join("absent.icc")).is_err());
    // description « text » trop courte : ignoree
    let mut short = v2_profile();
    let at = u32::from_be_bytes(short[136..140].try_into().unwrap()) as usize;
    short[at..at + 4].copy_from_slice(b"text");
    short[140..144].copy_from_slice(&6u32.to_be_bytes());
    assert_eq!(Profile::parse(short).unwrap().description, "");
    // tronque
    let v = v2_profile();
    assert!(Profile::parse(v[..v.len() / 2].to_vec()).is_err());
}

#[test]
fn srgb_profile_is_well_formed() {
    let p = icc::srgb_profile();
    assert_eq!(&p[36..40], b"acsp");
    assert_eq!(u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as usize, p.len());
    assert_eq!(&p[16..20], b"RGB ");
    let n = u32::from_be_bytes([p[128], p[129], p[130], p[131]]) as usize;
    let tags: Vec<&[u8]> = (0..n).map(|i| &p[132 + 12 * i..136 + 12 * i]).collect();
    for t in [b"desc", b"cprt", b"wtpt", b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC"] { assert!(tags.contains(&&t[..]), "{:?}", std::str::from_utf8(t)); }
}

fn image_stream(pdf: &[u8]) -> Vec<u8> {
    let key = b"/Subtype /Image";
    let at = pdf.windows(key.len()).position(|w| w == key).unwrap();
    let lk = b"/Length ";
    let p = at + pdf[at..].windows(lk.len()).position(|w| w == lk).unwrap() + lk.len();
    let end = pdf[p..].iter().position(|&b| b == b' ').unwrap();
    let len: usize = std::str::from_utf8(&pdf[p..p + end]).unwrap().parse().unwrap();
    let start = p + pdf[p..].windows(7).position(|w| w == b"stream\n").unwrap() + 7;
    zlib_decompress_fixed(&pdf[start..start + len]).unwrap()
}

#[test]
fn pdf_rgb_is_tagged_srgb_with_boxes() {
    let c = Cover::default();
    let sheet = c.layout(72, Path::new(".")).background();
    let text = String::from_utf8_lossy(&c.to_pdf(&sheet, "t")).into_owned();
    assert!(text.contains("/ColorSpace [/ICCBased 7 0 R]") && text.contains("/N 3 /Alternate /DeviceRGB"));
    assert!(text.contains("/BleedBox [0.000 0.000 779.528 436.535]"));
    // coupe : 3 mm (8,504 points) de chaque cote
    assert!(text.contains("/TrimBox [8.504 8.504 771.024 428.031]"), "{}", &text[..600]);
    assert!(!text.contains("GTS_PDFX") && !text.contains("DeviceCMYK"));
}

#[test]
fn pdf_cmyk_with_profile_is_pdfx1a() {
    let mut c = Cover::default();
    c.marks = true;
    let sheet = c.layout(72, Path::new(".")).background();
    let t = Arc::new(CmykTransform::new(Some(Arc::new(Profile::parse(v2_profile()).unwrap())), Intent::Relative));
    let color = ColorOut::Cmyk(t.clone());
    let pdf = c.to_pdf_color(&sheet, "t", &color);
    let text = String::from_utf8_lossy(&pdf).into_owned();
    assert!(text.starts_with("%PDF-1.3"));
    for k in ["/ColorSpace /DeviceCMYK", "/GTS_PDFXVersion (PDF/X-1:2001)", "/GTS_PDFXConformance (PDF/X-1a:2001)", "/OutputIntents [8 0 R]", "/S /GTS_PDFX",
        "/OutputCondition (Test CMYK v2) /OutputConditionIdentifier (Custom)", "/DestOutputProfile 7 0 R", "/N 4 /Alternate /DeviceCMYK", "/Trapped /False", "/ID [<", "/CreationDate (D:", "0 0 0 1 K", "/TrimBox"] {
        assert!(text.contains(k), "absent : {k}");
    }
    assert!(!text.contains(" RG ") && !text.contains("DeviceRGB") && !text.contains("RegistryName"));
    // profil ICC v4 : inconnu de PDF/X-1a, le PDF ne s'en reclame pas mais garde le profil
    let mut v4 = v4_profile();
    v4[8] = 4;
    let t4 = CmykTransform::new(Some(Arc::new(Profile::parse(v4).unwrap())), Intent::Relative);
    let p4 = String::from_utf8_lossy(&c.to_pdf_color(&sheet, "t", &ColorOut::Cmyk(Arc::new(t4)))).into_owned();
    assert!(p4.starts_with("%PDF-1.7") && p4.contains("/DestOutputProfile 7 0 R") && p4.contains("/OutputIntents") && !p4.contains("GTS_PDFXVersion"));
    let raw = image_stream(&pdf);
    assert_eq!(raw.len(), (sheet.width * sheet.height * 4) as usize);
    let p0 = sheet.pixel(0, 0);
    assert_eq!(&raw[..4], &t.convert([p0[0], p0[1], p0[2]]));
    // le profil incorpore est celui du fichier
    let key = b"/N 4 /Alternate /DeviceCMYK /Filter /FlateDecode /Length ";
    let p = pdf.windows(key.len()).position(|w| w == key).unwrap() + key.len();
    let end = pdf[p..].iter().position(|&b| b == b' ').unwrap();
    let len: usize = std::str::from_utf8(&pdf[p..p + end]).unwrap().parse().unwrap();
    let start = p + pdf[p..].windows(7).position(|w| w == b"stream\n").unwrap() + 7;
    assert_eq!(zlib_decompress_fixed(&pdf[start..start + len]).unwrap(), v2_profile());
    // A4 et etiquette en CMJN
    assert!(String::from_utf8_lossy(&c.to_pdf_a4_color(&sheet, "a4", &color).unwrap()).contains("/DeviceCMYK"));
    let l = DiscLabel::default();
    let ls = l.layout_with(72, Path::new("."), &Default::default()).background();
    let lp = String::from_utf8_lossy(&l.to_pdf_color(&ls, "e", &color)).into_owned();
    assert!(lp.contains("/DeviceCMYK") && lp.contains("W* n"));
    std::fs::write(std::env::temp_dir().join("bd_cover_cmyk.pdf"), &pdf).unwrap();
}

#[test]
fn pdf_cmyk_without_profile_is_plain() {
    let c = Cover::default();
    let sheet = c.layout(72, Path::new(".")).background();
    let color = PrintColor { cmyk: true, ..Default::default() }.output(Path::new(".")).unwrap();
    let pdf = c.to_pdf_color(&sheet, "t", &color);
    let text = String::from_utf8_lossy(&pdf).into_owned();
    assert!(text.starts_with("%PDF-1.4") && text.contains("/DeviceCMYK") && !text.contains("GTS_PDFX") && !text.contains("ICCBased"));
    // conversion approchee : blanc -> rien, noir -> noir seul
    let ColorOut::Cmyk(t) = &color else { panic!() };
    assert_eq!(t.convert([255, 255, 255]), [0, 0, 0, 0]);
    assert_eq!(t.convert([0, 0, 0]), [0, 0, 0, 255]);
    assert_eq!(t.convert([255, 0, 0]), [0, 255, 255, 0]);
    // xref coherente
    let at = |hay: &[u8], pat: &[u8]| hay.windows(pat.len()).rposition(|w| w == pat).unwrap();
    let sx = at(&pdf, b"startxref\n") + 10;
    let xref_at: usize = std::str::from_utf8(&pdf[sx..]).unwrap().lines().next().unwrap().parse().unwrap();
    assert!(pdf[xref_at..].starts_with(b"xref\n0 7\n"));
}

#[test]
fn tiff_cmyk_layout() {
    let mut im = RgbaImage::new(5, 3);
    for y in 0..3 { for x in 0..5 { im.set(x, y, [x as u8 * 50, 100, 200, 255]); } }
    let t = CmykTransform::new(Some(Arc::new(Profile::parse(v4_profile()).unwrap())), Intent::Perceptual);
    let px = t.image(&im);
    let tif = bdauthor_core::tiff::write_tiff(5, 3, 4, &px, 300, Some(&v4_profile()));
    assert_eq!(&tif[..4], b"II\x2A\x00");
    let u16_at = |o: usize| u16::from_le_bytes([tif[o], tif[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([tif[o], tif[o + 1], tif[o + 2], tif[o + 3]]);
    let ifd = u32_at(4) as usize;
    let n = u16_at(ifd) as usize;
    let mut tags = std::collections::BTreeMap::new();
    for i in 0..n {
        let e = ifd + 2 + 12 * i;
        tags.insert(u16_at(e), (u16_at(e + 2), u32_at(e + 4), u32_at(e + 8)));
    }
    let keys: Vec<u16> = tags.keys().copied().collect();
    assert!(keys.windows(2).all(|w| w[0] < w[1]), "balises triees");
    assert_eq!(tags[&256].2, 5);
    assert_eq!(tags[&257].2, 3);
    assert_eq!(tags[&262].2 & 0xFFFF, 5);
    assert_eq!(tags[&277].2 & 0xFFFF, 4);
    assert_eq!(tags[&332].2 & 0xFFFF, 1);
    let (_, cnt, off) = tags[&34675];
    assert_eq!(&tif[off as usize..(off + cnt) as usize], &v4_profile()[..]);
    let r = tags[&282].2 as usize;
    assert_eq!((u32_at(r), u32_at(r + 4)), (300, 1));
    // une seule bande : les pixels CMJN se relisent
    let (so, sc) = (tags[&273].2 as usize, tags[&279].2 as usize);
    assert_eq!(zlib_decompress_fixed(&tif[so..so + sc]).unwrap(), px);
}

#[test]
fn png_print_is_srgb() {
    let im = RgbaImage::new(2, 2);
    let png = bdauthor_core::png::write_png_print(&im, 300);
    let pos = |k: &[u8]| png.windows(4).position(|w| w == k).unwrap();
    assert!(pos(b"sRGB") < pos(b"IDAT") && pos(b"gAMA") < pos(b"IDAT") && pos(b"cHRM") < pos(b"IDAT"));
}

#[test]
fn print_color_is_saved_in_the_project() {
    let mut m = ProjectModel::default();
    assert!(!m.to_json().contains("print_color"));
    m.print = PrintColor { cmyk: true, profile: "profils/ISOcoated_v2.icc".into(), intent: Intent::Relative };
    let j = m.to_json();
    assert!(j.contains("\"print_color\"") && j.contains("\"cmyk\"") && j.contains("relative_colorimetric"));
    let back = ProjectModel::from_json(&j).unwrap();
    assert_eq!(back.print, m.print);
    assert_eq!(m.print.profile_path(Path::new("/projet")).unwrap(), Path::new("/projet").join("profils/ISOcoated_v2.icc"));
    // profil introuvable : erreur claire a l'export
    assert!(m.print.output(Path::new(".")).is_err());
}

/// Profil CMJN fourni avec Windows (« Recommended SWOP ») : vraie table mft2, si present.
#[test]
fn windows_swop_profile_if_present() {
    let p = Path::new(r"C:\Windows\System32\spool\drivers\color\RSWOP.icm");
    if !p.exists() { return; }
    let prof = icc::load_cmyk(p).unwrap();
    assert!(prof.can_proof());
    let t = CmykTransform::new(Some(Arc::new(prof)), Intent::Perceptual);
    let w = t.convert([255, 255, 255]);
    assert!(w.iter().all(|&v| v < 8), "blanc {w:?}");
    let k = t.convert([0, 0, 0]);
    assert!(k[3] > 240, "noir {k:?}");
    let g = t.convert([128, 128, 128]);
    assert!(g.iter().all(|&v| v > 30 && v < 120), "gris {g:?}");
    let r = t.convert([255, 0, 0]);
    assert!(r[1] > 200 && r[2] > 200 && r[0] < 40, "rouge {r:?}");
    let b = t.convert([0, 0, 255]);
    assert!(b[0] > 200 && b[1] > 150 && b[2] < 40, "bleu {b:?}");
    // epreuvage : le bleu sRGB, hors de la gamme de l'offset, ressort nettement plus terne
    let pb = Proof::new(&t).unwrap().rgb([0, 0, 255]);
    assert!(pb[2] < 200 && pb[0] > 20, "epreuve du bleu {pb:?}");
}
