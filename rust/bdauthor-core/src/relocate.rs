//! Projet enregistre dans un autre dossier : ses chemins relatifs sont reecrits pour designer les memes fichiers depuis le nouveau
//! dossier (relatifs s'ils y sont, absolus sinon). Rien n'est copie.
use crate::audio::AudioSource;
use crate::cover::{Cover, CoverItem, CoverKind, DiscLabel};
use crate::design::{Designs, Item, Kind, PageMusic, PageVisual};
use crate::model::ProjectModel;
use crate::style::{ButtonStyle, ItemSounds};
use crate::subtitle::SubSource;
use std::path::{Path, PathBuf};

/// Passage du dossier de projet `old` au dossier `new`.
pub struct Relocation { old: PathBuf, new: PathBuf }

impl Relocation {
    /// `None` si les deux dossiers sont le meme.
    pub fn new(old: &Path, new: &Path) -> Option<Relocation> {
        let full = |p: &Path| std::path::absolute(if p.as_os_str().is_empty() { Path::new(".") } else { p }).unwrap_or_else(|_| p.to_path_buf());
        let (old, new) = (full(old), full(new));
        let same = match (std::fs::canonicalize(&old), std::fs::canonicalize(&new)) { (Ok(a), Ok(b)) => a == b, _ => old == new };
        (!same).then_some(Relocation { old, new })
    }

    /// Chemin d'un fichier (vide ou absolu : inchange).
    fn file(&self, p: &mut String) {
        if p.trim().is_empty() || Path::new(p.as_str()).is_absolute() { return; }
        let target = std::path::absolute(self.old.join(p.as_str())).unwrap_or_else(|_| self.old.join(p.as_str()));
        let inside = target.strip_prefix(&self.new).map(Path::to_path_buf).ok().or_else(|| {
            let (a, b) = (std::fs::canonicalize(&target).ok()?, std::fs::canonicalize(&self.new).ok()?);
            a.strip_prefix(&b).ok().map(Path::to_path_buf)
        });
        *p = inside.unwrap_or(target).to_string_lossy().replace('\\', "/");
    }

    /// Police : un fichier du projet, ou le nom d'une police installee (inchange).
    fn font(&self, p: &mut String) { if !p.is_empty() && self.old.join(p.as_str()).is_file() { self.file(p); } }

    fn style(&self, s: &mut ButtonStyle) {
        self.file(&mut s.sound_select);
        self.file(&mut s.sound_activate);
        self.font(&mut s.font);
    }

    /// Element d'une page de menu.
    pub fn item(&self, it: &mut Item) {
        match &mut it.kind {
            Kind::Text { font, .. } => self.font(font),
            Kind::Image { path, .. } => self.file(path),
            Kind::Slot { .. } | Kind::Nav { .. } | Kind::Shape { .. } => {}
        }
        if let Some(s) = &mut it.look.style { self.style(s); }
        if let Some(ItemSounds { select, activate }) = &mut it.look.sounds { self.file(select); self.file(activate); }
        let k = &mut it.look.skin;
        for p in [&mut k.normal, &mut k.selected, &mut k.activated].into_iter().chain(&mut k.sel_frames).chain(&mut k.normal_frames) { self.file(p); }
    }

    /// Menu principal, menus pop-up et style des boutons.
    pub fn designs(&self, d: &mut Designs) {
        self.style(&mut d.style);
        let popups = d.popup.iter_mut().chain(d.popup_custom.values_mut()).flat_map(|p| p.pages.iter_mut());
        for pg in d.free.iter_mut().chain(popups) {
            match &mut pg.bg.visual { PageVisual::Image(p) | PageVisual::Video(p, _) => self.file(p), PageVisual::Project => {} }
            match &mut pg.bg.music { PageMusic::File(p) => self.file(p), PageMusic::Project | PageMusic::Silent => {} }
            for it in &mut pg.items { self.item(it); }
        }
    }

    /// Element de jaquette ou d'etiquette.
    pub fn cover_item(&self, it: &mut CoverItem) {
        match &mut it.kind {
            CoverKind::Text { font, .. } => self.font(font),
            CoverKind::Image { path } => self.file(path),
            CoverKind::InfoTable { table } => self.font(&mut table.font),
            CoverKind::ChapterTable { table } => self.font(&mut table.font),
            CoverKind::Barcode { code } => self.font(&mut code.font),
            CoverKind::VideoImage { .. } | CoverKind::Shape { .. } => {}
        }
    }

    pub fn sheets(&self, (cover, label): &mut (Cover, DiscLabel)) {
        self.file(&mut cover.bg_image);
        self.file(&mut label.bg_image);
        for it in cover.items.iter_mut().chain(&mut label.items) { self.cover_item(it); }
    }

    /// Tout le projet. L'image ISO a produire n'est pas un fichier du projet : son chemin relatif suit le nouveau dossier.
    pub fn project(&self, m: &mut ProjectModel) {
        for v in &mut m.videos {
            self.file(&mut v.file);
            for t in &mut v.subs {
                if let SubSource::File(p) = &mut t.source { self.file(p); }
                self.font(&mut t.style.font);
            }
            for t in &mut v.audio { if let AudioSource::File(p) = &mut t.source { self.file(p); } }
        }
        for p in [&mut m.bg, &mut m.intro, &mut m.bg_video, &mut m.music, &mut m.print.profile] { self.file(p); }
        self.designs(&mut m.designs);
        let mut sheets = (std::mem::take(&mut m.cover), std::mem::take(&mut m.label));
        self.sheets(&mut sheets);
        (m.cover, m.label) = sheets;
    }
}
