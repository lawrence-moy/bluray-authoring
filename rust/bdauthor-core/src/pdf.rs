//! PDF minimal sans dependance : une page contenant une image (compressee) et, au choix, des traits de coupe.
//!
//! * RVB : image marquee sRGB (profil ICC incorpore) ;
//! * CMJN avec profil : PDF/X-1a:2001 (image CMJN, profil de l'imprimeur en « intention de sortie », boites de coupe et de fond
//!   perdu, traits en noir seul) ; avec un profil ICC v4, que PDF/X-1a (PDF 1.3) ne connait pas, le meme contenu en PDF 1.7 simple ;
//! * CMJN sans profil : image CMJN simple (conversion approchee).
use crate::deflate::zlib_compress;
use crate::icc::{over_white, srgb_profile, ColorOut};
use crate::palette::RgbaImage;

const MM: f64 = 72.0 / 25.4;

/// Millimetres -> points PDF.
pub fn mm_to_pt(mm: f64) -> f64 { mm * MM }

/// Page de `page_mm` (largeur, hauteur) portant `img` dans le rectangle `place_mm` (x, y depuis le coin haut gauche, largeur,
/// hauteur) ; `lines_mm` : traits (x1, y1, x2, y2) depuis le coin haut gauche, traces en noir (traits de coupe et de pliage).
pub fn image_pdf(page_mm: (f64, f64), img: &RgbaImage, place_mm: (f64, f64, f64, f64), lines_mm: &[(f64, f64, f64, f64)], title: &str) -> Vec<u8> {
    image_pdf_shaped(page_mm, img, place_mm, lines_mm, &[], &[], title)
}

/// Chemin d'un cercle (centre et rayon en points, origine en bas a gauche) en quatre courbes de Bezier.
fn circle_path(cx: f64, cy: f64, r: f64) -> String {
    let k = 0.552_284_749_8 * r;
    format!("{:.3} {:.3} m {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c h\n",
        cx + r, cy, cx + r, cy + k, cx + k, cy + r, cx, cy + r,
        cx - k, cy + r, cx - r, cy + k, cx - r, cy,
        cx - r, cy - k, cx - k, cy - r, cx, cy - r,
        cx + k, cy - r, cx + r, cy - k, cx + r, cy)
}

/// Comme `image_pdf`, avec en plus : `clip_mm` = cercles (centre x, y depuis le coin haut gauche, rayon) qui decoupent l'image (regle
/// pair-impair : un cercle interieur fait un trou) et `circles_mm` = cercles traces en noir (reperes).
pub fn image_pdf_shaped(page_mm: (f64, f64), img: &RgbaImage, place_mm: (f64, f64, f64, f64), lines_mm: &[(f64, f64, f64, f64)], clip_mm: &[(f64, f64, f64)], circles_mm: &[(f64, f64, f64)], title: &str) -> Vec<u8> {
    sheet_pdf(&SheetPage { page_mm, img, place_mm, bleed_mm: 0.0, lines_mm, clip_mm, circles_mm, title, color: &ColorOut::Rgb })
}

/// Page d'export d'une feuille (jaquette, etiquette).
pub struct SheetPage<'a> {
    pub page_mm: (f64, f64),
    pub img: &'a RgbaImage,
    /// rectangle de l'image (fond perdu compris), depuis le coin haut gauche de la page
    pub place_mm: (f64, f64, f64, f64),
    /// fond perdu de l'image : la boite de coupe (TrimBox) est `place_mm` reduit d'autant
    pub bleed_mm: f64,
    pub lines_mm: &'a [(f64, f64, f64, f64)],
    pub clip_mm: &'a [(f64, f64, f64)],
    pub circles_mm: &'a [(f64, f64, f64)],
    pub title: &'a str,
    pub color: &'a ColorOut,
}

/// Date PDF (« D:AAAAMMJJHHmmSSZ ») de l'instant present, en temps universel.
fn pdf_date() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // jours depuis 1970 -> date civile (algorithme de H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("D:{year:04}{month:02}{day:02}{:02}{:02}{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Chaine PDF : litterale (caracteres speciaux echappes) si le texte est en ASCII, sinon en UTF-16 et en hexadecimal.
fn pdf_string(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.is_ascii() { return format!("({})", s.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")); }
    format!("<FEFF{}>", s.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>())
}

/// Texte PDF litteral sur : ASCII, sans parentheses ni barre oblique inverse.
fn pdf_text(s: &str) -> String { s.chars().filter(|c| c.is_ascii() && !c.is_ascii_control() && !matches!(c, '(' | ')' | '\\')).collect() }

/// Empreinte (FNV-1a 64 bits, deux graines) servant d'identifiant de fichier.
fn file_id(data: &[u8]) -> String {
    let h = |seed: u64| data.iter().fold(seed, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{:016x}{:016x}", h(0xcbf2_9ce4_8422_2325), h(0x8422_2325_cbf2_9ce4))
}

pub fn sheet_pdf(p: &SheetPage) -> Vec<u8> {
    let (pw, ph) = (p.page_mm.0 * MM, p.page_mm.1 * MM);
    let img = p.img;
    let cmyk = match p.color { ColorOut::Cmyk(t) => Some(t), ColorOut::Rgb => None };
    let profile = cmyk.and_then(|t| t.profile());
    // PDF/X-1a seulement avec un profil de sortie connu, au format ICC v2
    let pdfx = profile.is_some_and(|p| p.version() < 4);
    let pixels: Vec<u8> = match cmyk {
        Some(t) => t.image(img),
        None => {
            let mut rgb = Vec::with_capacity((img.width * img.height * 3) as usize);
            for px in img.data.chunks_exact(4) { rgb.extend_from_slice(&over_white([px[0], px[1], px[2], px[3]])); }
            rgb
        }
    };
    let z = zlib_compress(&pixels);
    let (x, y, w, h) = (p.place_mm.0 * MM, ph - (p.place_mm.1 + p.place_mm.3) * MM, p.place_mm.2 * MM, p.place_mm.3 * MM);
    let mut content = String::from("q\n");
    if !p.clip_mm.is_empty() {
        for c in p.clip_mm { content.push_str(&circle_path(c.0 * MM, ph - c.1 * MM, c.2 * MM)); }
        content.push_str("W* n\n");
    }
    content.push_str(&format!("{w:.3} 0 0 {h:.3} {x:.3} {y:.3} cm /Im0 Do Q\n"));
    if !p.lines_mm.is_empty() || !p.circles_mm.is_empty() {
        content.push_str(if cmyk.is_some() { "0 0 0 1 K 0.25 w\n" } else { "0 0 0 RG 0.25 w\n" });
        for c in p.circles_mm { content.push_str(&circle_path(c.0 * MM, ph - c.1 * MM, c.2 * MM)); content.push_str("S\n"); }
        for l in p.lines_mm {
            content.push_str(&format!("{:.3} {:.3} m {:.3} {:.3} l S\n", l.0 * MM, ph - l.1 * MM, l.2 * MM, ph - l.3 * MM));
        }
    }
    // boites : fond perdu = image (bornee a la page), coupe = image moins le fond perdu
    let bl = p.bleed_mm.max(0.0) * MM;
    let clampx = |v: f64| v.clamp(0.0, pw);
    let clampy = |v: f64| v.clamp(0.0, ph);
    let bleed_box = (clampx(x), clampy(y), clampx(x + w), clampy(y + h));
    let trim_box = (clampx(x + bl), clampy(y + bl), clampx(x + w - bl), clampy(y + h - bl));
    let bx = |b: (f64, f64, f64, f64)| format!("[{:.3} {:.3} {:.3} {:.3}]", b.0, b.1, b.2, b.3);

    let title = pdf_string(p.title);
    let mut out: Vec<u8> = if pdfx { b"%PDF-1.3\n%\xE2\xE3\xCF\xD3\n".to_vec() } else if profile.is_some() { b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec() } else { b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec() };
    let mut offsets: Vec<usize> = Vec::new();
    let mut obj = |out: &mut Vec<u8>, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    let stream = |dict: String, data: &[u8]| -> Vec<u8> {
        let mut s = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        s.extend_from_slice(data);
        s.extend_from_slice(b"\nendstream");
        s
    };
    // 1 catalogue, 2 pages, 3 page, 4 contenu, 5 image, 6 informations, 7 profil ICC, 8 intention de sortie (PDF/X)
    let intents = if profile.is_some() { " /OutputIntents [8 0 R]" } else { "" };
    obj(&mut out, format!("<< /Type /Catalog /Pages 2 0 R{intents} >>").as_bytes());
    obj(&mut out, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    obj(&mut out, format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.3} {ph:.3}] /BleedBox {} /TrimBox {} /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>", bx(bleed_box), bx(trim_box)).as_bytes());
    let mut cs = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    cs.extend_from_slice(content.as_bytes());
    cs.extend_from_slice(b"endstream");
    obj(&mut out, &cs);
    let space = if cmyk.is_some() { "/DeviceCMYK" } else { "[/ICCBased 7 0 R]" };
    obj(&mut out, &stream(format!("/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {space} /BitsPerComponent 8 /Filter /FlateDecode", img.width, img.height), &z));
    let date = pdf_date();
    let mut info = format!("<< /Title {title} /Producer (bdauthor) /Creator (bdauthor) /CreationDate ({date}) /ModDate ({date})");
    if pdfx { info.push_str(" /Trapped /False /GTS_PDFXVersion (PDF/X-1:2001) /GTS_PDFXConformance (PDF/X-1a:2001)"); }
    info.push_str(" >>");
    obj(&mut out, info.as_bytes());
    match (cmyk, profile) {
        (_, Some(pr)) => {
            obj(&mut out, &stream("/N 4 /Alternate /DeviceCMYK /Filter /FlateDecode".into(), &zlib_compress(&pr.bytes)));
            let name = pdf_text(&pr.name());
            let name = if name.trim().is_empty() { "CMYK".to_string() } else { name };
            // « Custom » : condition decrite par le profil incorpore, et non inscrite au registre de l'ICC
            obj(&mut out, format!("<< /Type /OutputIntent /S /GTS_PDFX /OutputCondition ({name}) /OutputConditionIdentifier (Custom) /Info ({name}) /DestOutputProfile 7 0 R >>").as_bytes());
        }
        (None, None) => obj(&mut out, &stream("/N 3 /Alternate /DeviceRGB /Filter /FlateDecode".into(), &zlib_compress(srgb_profile()))),
        (Some(_), None) => {}
    }
    let id = file_id(&out);
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets { out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes()); }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 6 0 R /ID [<{id}> <{id}>] >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes());
    out
}
