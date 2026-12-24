//! Ecriture d'un dossier BDMV : fichiers + copies BACKUP + dossiers vides du disque de reference.
use std::collections::BTreeMap;
use std::io::Result;
use std::path::{Path, PathBuf};

/// Dossier provisoire des clips, dans le dossier de sortie (meme volume : ils sont ensuite deplaces, pas copies).
const STAGING: &str = ".bdauthor_construction";

/// Disque en cours de construction. Les clips (`STREAM/`, de loin les plus gros) sont ecrits des qu'ils sont prets, pour ne pas
/// garder tout le disque en memoire ; les autres fichiers attendent `finish`. Un disque deja present dans le dossier de sortie
/// n'est modifie que par `finish` : une construction abandonnee (erreur, annulation) n'y touche pas et ne laisse rien derriere elle.
pub struct DiscWriter {
    out_dir: PathBuf,
    staging: PathBuf,
    /// le dossier de sortie n'existait pas : retire s'il est encore vide apres un abandon
    created_out: bool,
    files: BTreeMap<String, Vec<u8>>,
    /// clips deja ecrits : chemin relatif a BDMV -> taille
    streams: BTreeMap<String, u64>,
}

impl DiscWriter {
    pub fn new(out_dir: &Path) -> Result<Self> {
        let staging = out_dir.join(STAGING);
        let created_out = !out_dir.exists();
        // reste d'une construction interrompue brutalement (application fermee de force)
        if staging.exists() { std::fs::remove_dir_all(&staging)?; }
        std::fs::create_dir_all(staging.join("STREAM"))?;
        Ok(DiscWriter { out_dir: out_dir.to_path_buf(), staging, created_out, files: BTreeMap::new(), streams: BTreeMap::new() })
    }

    /// Ajoute un fichier (`rel` : chemin relatif a BDMV).
    pub fn insert(&mut self, rel: String, data: Vec<u8>) -> Result<()> {
        if rel.starts_with("STREAM/") {
            std::fs::write(self.staging.join(&rel), &data)?;
            self.streams.insert(rel, data.len() as u64);
        } else {
            self.files.insert(rel, data);
        }
        Ok(())
    }

    /// Chemin d'un fichier de travail, sur le volume de sortie ; supprime avec la construction s'il n'est pas devenu un clip.
    pub fn work_path(&self, name: &str) -> PathBuf { self.staging.join(name) }

    /// Ajoute un clip deja ecrit dans un fichier, sans le charger en memoire : deplace s'il vient de `work_path`, copie sinon (cache).
    pub fn insert_clip(&mut self, rel: String, file: &Path) -> Result<()> {
        let dst = self.staging.join(&rel);
        if file.starts_with(&self.staging) { std::fs::rename(file, &dst)?; } else { std::fs::copy(file, &dst)?; }
        let len = std::fs::metadata(&dst)?.len();
        self.streams.insert(rel, len);
        Ok(())
    }

    /// Taille d'un clip deja ajoute.
    pub fn stream_len(&self, rel: &str) -> Option<u64> { self.streams.get(rel).copied() }

    pub fn total_stream_bytes(&self) -> u64 { self.streams.values().sum() }

    /// Met le disque en place. Les copies BACKUP couvrent tout sauf STREAM et AUXDATA (sons des menus).
    pub fn finish(self) -> Result<()> {
        let root = self.out_dir.join("BDMV");
        for d in ["STREAM", "AUXDATA", "BDJO", "JAR", "META"] { std::fs::create_dir_all(root.join(d))?; }
        for rel in self.streams.keys() { std::fs::rename(self.staging.join(rel), root.join(rel))?; }
        let backups = self.files.iter().filter(|(k, _)| !k.starts_with("AUXDATA")).map(|(k, v)| (format!("BACKUP/{k}"), v));
        for (rel, data) in self.files.iter().map(|(k, v)| (k.clone(), v)).chain(backups) {
            let path = root.join(&rel);
            if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
            std::fs::write(path, data)?;
        }
        std::fs::create_dir_all(self.out_dir.join("CERTIFICATE"))
    }
}

impl Drop for DiscWriter {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.staging);
        // `remove_dir` echoue sur un dossier non vide : seul un dossier cree pour rien disparait
        if self.created_out { let _ = std::fs::remove_dir(&self.out_dir); }
    }
}
