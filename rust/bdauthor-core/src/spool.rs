//! Contenu des images et trames audio d'un flux, en memoire (petits flux, tests) ou sur le disque (films) : le lecteur (`film`) et le
//! multiplexeur (`vmux`) ne gardent alors en memoire que les horodatages et la place de chaque morceau. Les images et le
//! TrueHD, de loin les plus gros, sont relus dans le flux d'origine lui-meme ; les autres trames audio sont recopiees dans un fichier
//! tampon.
use std::fs::File;
use crate::m2ts::{parse_packet, Source};
use std::io::{Error, Read, Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Un morceau de donnees, tenu en memoire ou range dans un fichier.
pub trait Blob: Clone + Default {
    fn size(&self) -> usize;
    fn is_blank(&self) -> bool { self.size() == 0 }
}
impl Blob for Vec<u8> {
    fn size(&self) -> usize { self.len() }
}

/// Place d'un morceau dans un `Spool` : octet du fichier tampon, ou (`IN_SOURCE`) endroit du flux d'origine, voir `Place`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Span {
    off: u64,
    len: u32,
}
const IN_SOURCE: u64 = 1 << 63;

/// Endroit d'un morceau dans le flux lu : `skip` octets apres le debut du contenu du PES qui commence au paquet `packet`. Le morceau
/// peut continuer dans les PES suivants du meme PID.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub pid: u16,
    pub packet: usize,
    pub skip: usize,
}
/// Rangement d'un `Place` dans `Span::off` : rang du PID (7 bits), `skip` (20 bits), paquet (36 bits).
const SKIP_BITS: u32 = 20;
const PACKET_BITS: u32 = 36;

impl Blob for Span {
    fn size(&self) -> usize { self.len as usize }
}

/// Fenetre de lecture d'un fichier.
#[derive(Default)]
struct Window {
    buf: Vec<u8>,
    start: u64,
}

impl Window {
    /// Octets `off..off + len` de `f`, qui en a `end` ; la fenetre avance si besoin.
    fn read(&mut self, mut f: &File, off: u64, len: usize, end: u64) -> Result<&[u8]> {
        if off < self.start || off + len as u64 > self.start + self.buf.len() as u64 {
            let n = (len.max(Spool::CHUNK) as u64).min(end.saturating_sub(off));
            // vide d'abord : apres une erreur de lecture, la fenetre ne doit rien annoncer
            self.buf.clear();
            f.seek(SeekFrom::Start(off))?;
            f.take(n).read_to_end(&mut self.buf)?;
            self.start = off;
        }
        let a = (off - self.start) as usize;
        self.buf.get(a..a + len).ok_or_else(|| Error::other("morceau hors du fichier"))
    }
}

/// Position de lecture d'un flux (video ou piste audio) : chacun avance a son rythme, dans le fichier tampon et dans le flux d'origine.
#[derive(Default)]
pub struct Cursor {
    spool: Window,
    source: Window,
    /// dernier morceau relu dans le flux d'origine
    piece: Vec<u8>,
}

/// Flux d'origine, lu sur place : paquets de `unit` octets, PID rencontres.
struct Origin {
    file: File,
    size: u64,
    unit: usize,
    pids: Vec<u16>,
}

impl Origin {
    /// Relit dans `c` le morceau de `len` octets range en `off`.
    fn read<'a>(&self, off: u64, len: usize, c: &'a mut Cursor) -> Result<&'a [u8]> {
        let mut n = off & ((1 << PACKET_BITS) - 1);
        let mut skip = (off >> PACKET_BITS) as usize & ((1 << SKIP_BITS) - 1);
        let pid = self.pids[((off & !IN_SOURCE) >> (PACKET_BITS + SKIP_BITS)) as usize];
        c.piece.clear();
        // en-tete du PES en cours, tant qu'il n'est pas complet : 9 octets, puis autant que l'annonce le dernier
        let mut head: Option<Vec<u8>> = None;
        while c.piece.len() < len {
            let raw = c.source.read(&self.file, n * self.unit as u64, self.unit, self.size)?;
            let p = parse_packet(n as usize, 0, &raw[self.unit - 188..]).map_err(|e| Error::other(e.0))?;
            n += 1;
            if p.pid != pid || p.payload.is_empty() { continue; }
            if p.pusi { head = Some(Vec::new()); }
            let mut data = p.payload;
            if let Some(h) = &mut head {
                h.extend_from_slice(data);
                if h.len() < 9 || h.len() < 9 + h[8] as usize { continue; }
                data = &data[data.len() - (h.len() - 9 - h[8] as usize)..];
                head = None;
            }
            let k = skip.min(data.len());
            skip -= k;
            data = &data[k..];
            c.piece.extend_from_slice(&data[..data.len().min(len - c.piece.len())]);
        }
        Ok(&c.piece)
    }
}


/// Range les morceaux et les relit.
pub trait Store<D: Blob> {
    fn put(&mut self, data: Vec<u8>) -> Result<D>;
    /// Morceau qui se trouve aussi dans le flux lu, a l'endroit `at`.
    fn put_in_place(&mut self, data: Vec<u8>, _at: Place) -> Result<D> { self.put(data) }
    /// Morceau qui commence a l'octet `skip` du morceau `base` et se poursuit dans ceux qui le suivent dans le flux lu.
    fn put_from(&mut self, data: Vec<u8>, _base: &D, _skip: usize) -> Result<D> { self.put(data) }
    fn get<'a>(&'a self, d: &'a D, c: &'a mut Cursor) -> Result<&'a [u8]>;
}

/// Morceaux gardes en memoire.
pub struct Memory;
impl Store<Vec<u8>> for Memory {
    fn put(&mut self, data: Vec<u8>) -> Result<Vec<u8>> { Ok(data) }
    fn get<'a>(&'a self, d: &'a Vec<u8>, _: &'a mut Cursor) -> Result<&'a [u8]> { Ok(d) }
}

/// Fichier tampon, supprime a la destruction.
pub struct Spool {
    path: PathBuf,
    file: Option<File>,
    /// fin de ce qui est ecrit dans le fichier ; `tail` : la suite, pas encore ecrite
    written: u64,
    tail: Vec<u8>,
    origin: Option<Origin>,
}

impl Spool {
    /// Taille d'une ecriture et d'une fenetre de lecture.
    const CHUNK: usize = 256 * 1024;

    pub fn create(path: &Path) -> Result<Spool> {
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        Ok(Spool { path: path.to_path_buf(), file: Some(file), written: 0, tail: Vec::new(), origin: None })
    }

    /// Les morceaux donnes avec leur endroit resteront dans le fichier `src`, qui ne doit pas changer tant que ce `Spool` existe.
    pub fn read_in_place(&mut self, src: Source) -> Result<()> {
        let (path, unit) = match src { Source::M2tsFile(p) => (p, 192), Source::TsFile(p) => (p, 188), _ => return Ok(()) };
        let file = File::open(path)?;
        self.origin = Some(Origin { size: file.metadata()?.len(), file, unit, pids: Vec::new() });
        Ok(())
    }

    fn file(&self) -> &File { self.file.as_ref().expect("fichier tampon ouvert jusqu'a la destruction") }
}

impl Store<Span> for Spool {
    fn put_in_place(&mut self, data: Vec<u8>, at: Place) -> Result<Span> {
        let len = u32::try_from(data.len()).map_err(|_| Error::other("morceau trop grand"))?;
        let Some(o) = &mut self.origin else { return self.put(data) };
        let k = o.pids.iter().position(|p| *p == at.pid).unwrap_or_else(|| { o.pids.push(at.pid); o.pids.len() - 1 });
        if k >= 128 || at.skip >> SKIP_BITS != 0 || at.packet as u64 >> PACKET_BITS != 0 { return self.put(data); }
        Ok(Span { off: IN_SOURCE | (k as u64) << (PACKET_BITS + SKIP_BITS) | (at.skip as u64) << PACKET_BITS | at.packet as u64, len })
    }

    fn put_from(&mut self, data: Vec<u8>, base: &Span, skip: usize) -> Result<Span> {
        let len = u32::try_from(data.len()).map_err(|_| Error::other("morceau trop grand"))?;
        let from = (base.off >> PACKET_BITS) as usize & ((1 << SKIP_BITS) - 1);
        if base.off & IN_SOURCE == 0 || (from + skip) >> SKIP_BITS != 0 { return self.put(data); }
        Ok(Span { off: base.off + ((skip as u64) << PACKET_BITS), len })
    }

    fn put(&mut self, data: Vec<u8>) -> Result<Span> {
        let len = u32::try_from(data.len()).map_err(|_| Error::other("morceau trop grand"))?;
        let span = Span { off: self.written + self.tail.len() as u64, len };
        self.tail.extend_from_slice(&data);
        // un morceau est toujours entierement dans le fichier ou entierement dans `tail`
        if self.tail.len() >= Self::CHUNK {
            let mut f = self.file();
            f.seek(SeekFrom::Start(self.written))?;
            f.write_all(&self.tail)?;
            self.written += self.tail.len() as u64;
            self.tail.clear();
        }
        Ok(span)
    }

    fn get<'a>(&'a self, d: &'a Span, c: &'a mut Cursor) -> Result<&'a [u8]> {
        let len = d.len as usize;
        if d.off & IN_SOURCE != 0 {
            return self.origin.as_ref().ok_or_else(|| Error::other("flux d'origine absent"))?.read(d.off, len, c);
        }
        if d.off >= self.written {
            let a = (d.off - self.written) as usize;
            return self.tail.get(a..a + len).ok_or_else(|| Error::other("morceau hors du fichier tampon"));
        }
        c.spool.read(self.file(), d.off, len, self.written)
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        // le fichier doit etre ferme avant d'etre supprime (Windows)
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_come_back_in_any_order() {
        let path = std::env::temp_dir().join(format!("bdauthor_spool_{}", std::process::id()));
        let mut s = Spool::create(&path).unwrap();
        // petits morceaux, un plus grand que la fenetre, et une fin pas encore ecrite dans le fichier
        let sizes = [10usize, 0, 100_000, 700_000, 5, 200_000, 90_000, 33];
        let data: Vec<Vec<u8>> = sizes.iter().enumerate().map(|(k, n)| (0..*n).map(|i| (i * 7 + k) as u8).collect()).collect();
        let spans: Vec<Span> = data.iter().map(|d| s.put(d.clone()).unwrap()).collect();
        assert!(!s.tail.is_empty() && s.written > 0);
        let mut c = Cursor::default();
        for k in [0, 1, 2, 3, 4, 5, 6, 7, 3, 0, 6, 2] { assert!(s.get(&spans[k], &mut c).unwrap() == data[k], "morceau {k}"); }
        // ajout apres lecture
        let x = s.put(vec![9; 300_000]).unwrap();
        assert!(s.get(&x, &mut c).unwrap() == vec![9; 300_000] && s.get(&spans[7], &mut c).unwrap() == data[7]);
        drop(s);
        assert!(!path.exists());
    }
}
