//! Contenu des images et trames audio d'un flux, en memoire (petits flux, tests) ou dans un fichier tampon (films) : le lecteur
//! (`film`) et le multiplexeur (`vmux`) ne gardent alors en memoire que les horodatages et la place de chaque morceau.
use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Un morceau de donnees, tenu en memoire ou range dans un fichier.
pub trait Blob: Clone + Default {
    fn size(&self) -> usize;
    fn is_blank(&self) -> bool { self.size() == 0 }
}
impl Blob for Vec<u8> {
    fn size(&self) -> usize { self.len() }
}

/// Place d'un morceau dans un `Spool`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Span {
    off: u64,
    len: u32,
}
impl Blob for Span {
    fn size(&self) -> usize { self.len as usize }
}

/// Fenetre de lecture d'un fichier tampon. Une fenetre par flux lu : chacun avance dans le fichier a son rythme.
#[derive(Default)]
pub struct Cursor {
    buf: Vec<u8>,
    start: u64,
}

/// Range les morceaux et les relit.
pub trait Store<D: Blob> {
    fn put(&mut self, data: Vec<u8>) -> Result<D>;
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
}

impl Spool {
    /// Taille d'une ecriture et d'une fenetre de lecture.
    const CHUNK: usize = 256 * 1024;

    pub fn create(path: &Path) -> Result<Spool> {
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        Ok(Spool { path: path.to_path_buf(), file: Some(file), written: 0, tail: Vec::new() })
    }

    fn file(&self) -> &File { self.file.as_ref().expect("fichier tampon ouvert jusqu'a la destruction") }
}

impl Store<Span> for Spool {
    fn put(&mut self, data: Vec<u8>) -> Result<Span> {
        let len = u32::try_from(data.len()).map_err(|_| std::io::Error::other("morceau trop grand"))?;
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
        if d.off >= self.written {
            let a = (d.off - self.written) as usize;
            return self.tail.get(a..a + len).ok_or_else(|| std::io::Error::other("morceau hors du fichier tampon"));
        }
        let inside = d.off >= c.start && d.off + len as u64 <= c.start + c.buf.len() as u64;
        if !inside {
            let n = (len.max(Self::CHUNK) as u64).min(self.written - d.off) as usize;
            // vide d'abord : apres une erreur de lecture, la fenetre ne doit rien annoncer
            c.buf.clear();
            let mut f = self.file();
            f.seek(SeekFrom::Start(d.off))?;
            f.take(n as u64).read_to_end(&mut c.buf)?;
            c.start = d.off;
        }
        let a = (d.off - c.start) as usize;
        c.buf.get(a..a + len).ok_or_else(|| std::io::Error::other("morceau hors du fichier tampon"))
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
