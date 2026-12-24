//! Contenu des images et trames audio d'un flux, en memoire (petits flux, tests) ou sur le disque (films) : le lecteur (`film`) et le
//! multiplexeur (`vmux`) ne gardent alors en memoire que les horodatages et la place de chaque morceau. Les images, de loin les plus
//! grosses, sont relues dans le flux d'origine lui-meme ; seul l'audio, redecoupe en trames, est recopie dans un fichier tampon.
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

/// Place d'un morceau dans un `Spool` : octet du fichier tampon, ou (`IN_SOURCE`) premier paquet d'une image dans le flux d'origine.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Span {
    off: u64,
    len: u32,
}
const IN_SOURCE: u64 = 1 << 63;
impl Blob for Span {
    fn size(&self) -> usize { self.len as usize }
}

/// Fenetre de lecture d'un fichier tampon. Une fenetre par flux lu : chacun avance dans le fichier a son rythme.
#[derive(Default)]
pub struct Cursor {
    buf: Vec<u8>,
    start: u64,
    /// derniere image relue dans le flux d'origine (en-tete PES compris)
    pes: Vec<u8>,
}

impl Cursor {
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

/// Flux d'origine, lu sur place : paquets de `unit` octets, PID de la video.
struct Origin {
    file: File,
    size: u64,
    unit: usize,
    pid: u16,
}

/// Range les morceaux et les relit.
pub trait Store<D: Blob> {
    fn put(&mut self, data: Vec<u8>) -> Result<D>;
    /// Image dont le PES commence au paquet `first_packet` du flux lu.
    fn put_picture(&mut self, data: Vec<u8>, _first_packet: usize) -> Result<D> { self.put(data) }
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

    /// Les images du PID `pid` resteront dans le fichier `src`, qui ne doit pas changer tant que ce `Spool` existe.
    pub fn read_pictures_from(&mut self, src: Source, pid: u16) -> Result<()> {
        let (path, unit) = match src { Source::M2tsFile(p) => (p, 192), Source::TsFile(p) => (p, 188), _ => return Ok(()) };
        let file = File::open(path)?;
        self.origin = Some(Origin { size: file.metadata()?.len(), file, unit, pid });
        Ok(())
    }

    fn file(&self) -> &File { self.file.as_ref().expect("fichier tampon ouvert jusqu'a la destruction") }
}

impl Store<Span> for Spool {
    fn put_picture(&mut self, data: Vec<u8>, first_packet: usize) -> Result<Span> {
        if self.origin.is_none() { return self.put(data); }
        let len = u32::try_from(data.len()).map_err(|_| Error::other("morceau trop grand"))?;
        Ok(Span { off: first_packet as u64 | IN_SOURCE, len })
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
            let o = self.origin.as_ref().ok_or_else(|| Error::other("flux d'origine absent"))?;
            let mut pes = std::mem::take(&mut c.pes);
            pes.clear();
            let mut n = d.off & !IN_SOURCE;
            // en-tete PES : 9 octets, puis autant que l'annonce le dernier
            let head = loop {
                let head = if pes.len() < 9 { usize::MAX } else { 9 + pes[8] as usize };
                if head != usize::MAX && pes.len() >= head + len { break head; }
                let raw = c.read(&o.file, n * o.unit as u64, o.unit, o.size)?;
                let p = parse_packet(n as usize, 0, &raw[o.unit - 188..]).map_err(|e| Error::other(e.0))?;
                if p.pid == o.pid { pes.extend_from_slice(p.payload); }
                n += 1;
            };
            c.pes = pes;
            return Ok(&c.pes[head..head + len]);
        }
        if d.off >= self.written {
            let a = (d.off - self.written) as usize;
            return self.tail.get(a..a + len).ok_or_else(|| Error::other("morceau hors du fichier tampon"));
        }
        c.read(self.file(), d.off, len, self.written)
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
