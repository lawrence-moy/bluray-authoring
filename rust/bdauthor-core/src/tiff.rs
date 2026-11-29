//! TIFF sans dependance pour l'impression : image CMJN (ou RVB) 8 bits, compressee (Deflate), avec sa resolution et son profil
//! ICC. Le PNG ne sait pas porter de CMJN ; le TIFF est le format d'image que les imprimeurs acceptent en CMJN.
use crate::deflate::zlib_compress;

/// `pixels` : `channels` octets par pixel (3 : RVB, 4 : CMJN), lignes de haut en bas ; `icc` : profil incorpore (balise 34675).
pub fn write_tiff(width: u32, height: u32, channels: u16, pixels: &[u8], dpi: u32, icc: Option<&[u8]>) -> Vec<u8> {
    let stride = width as usize * channels as usize;
    // bandes d'environ 256 Kio
    let rows = ((256 * 1024) / stride.max(1)).clamp(1, height.max(1) as usize);
    let strips: Vec<Vec<u8>> = pixels.chunks((rows * stride).max(1)).map(zlib_compress).collect();
    let mut out: Vec<u8> = b"II\x2A\x00\0\0\0\0".to_vec();
    let pad = |out: &mut Vec<u8>| if out.len() % 2 == 1 { out.push(0) };
    // donnees d'abord, repertoire a la fin
    let mut offsets = vec![];
    for s in &strips {
        pad(&mut out);
        offsets.push(out.len() as u32);
        out.extend_from_slice(s);
    }
    let put = |out: &mut Vec<u8>, b: &[u8]| -> u32 { pad(out); let o = out.len() as u32; out.extend_from_slice(b); o };
    let bps: Vec<u8> = (0..channels).flat_map(|_| 8u16.to_le_bytes()).collect();
    let bps_off = put(&mut out, &bps);
    let res: Vec<u8> = [dpi, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    let res_off = put(&mut out, &res);
    let so: Vec<u8> = offsets.iter().flat_map(|v| v.to_le_bytes()).collect();
    let so_off = put(&mut out, &so);
    let sc: Vec<u8> = strips.iter().flat_map(|s| (s.len() as u32).to_le_bytes()).collect();
    let sc_off = put(&mut out, &sc);
    let soft = b"bdauthor\0";
    let soft_off = put(&mut out, soft);
    let icc_off = icc.map(|p| put(&mut out, p));
    // (balise, type, nombre, valeur ou decalage) ; types : 2 ASCII, 3 SHORT, 4 LONG, 5 RATIONAL, 7 UNDEFINED
    let n = strips.len() as u32;
    let mut e: Vec<(u16, u16, u32, u32)> = vec![
        (256, 4, 1, width), (257, 4, 1, height),
        (258, 3, channels as u32, if channels <= 2 { 8 } else { bps_off }),
        (259, 3, 1, 8), // Deflate (Adobe)
        (262, 3, 1, if channels == 4 { 5 } else { 2 }), // separations (CMJN) ou RVB
        (273, 4, n, if n == 1 { offsets[0] } else { so_off }),
        (277, 3, 1, channels as u32), (278, 4, 1, rows as u32),
        (279, 4, n, if n == 1 { strips[0].len() as u32 } else { sc_off }),
        (282, 5, 1, res_off), (283, 5, 1, res_off), (284, 3, 1, 1), (296, 3, 1, 2),
        (305, 2, soft.len() as u32, soft_off),
    ];
    if channels == 4 { e.push((332, 3, 1, 1)); } // jeu d'encres : CMJN
    if let (Some(p), Some(o)) = (icc, icc_off) { e.push((34675, 7, p.len() as u32, o)); }
    pad(&mut out);
    let ifd = out.len() as u32;
    out[4..8].copy_from_slice(&ifd.to_le_bytes());
    out.extend_from_slice(&(e.len() as u16).to_le_bytes());
    for (tag, ty, count, v) in e {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        // un SHORT unique se range dans les deux premiers octets du champ
        if ty == 3 && count == 1 { out.extend_from_slice(&(v as u16).to_le_bytes()); out.extend_from_slice(&[0, 0]); } else { out.extend_from_slice(&v.to_le_bytes()); }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}
