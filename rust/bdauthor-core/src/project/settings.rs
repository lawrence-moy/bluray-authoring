//! Lecture du projet JSON : reglages generaux, langues et pistes de chaque video.
use super::{bad, layout_failure, popup_errors, BuildEnv, Result, MAX_VIDEOS};
use crate::design::{Designs, PageDesign, Target};
use crate::ffmpeg::{EncodeOpts, Error};
use crate::i18n::tr;
use crate::json::{self, Value};
use crate::trf;
use std::path::{Path, PathBuf};

/// Le projet et ses reglages generaux.
pub(super) struct Settings {
    /// dossier du projet (les chemins relatifs en partent)
    pub(super) base: PathBuf,
    pub(super) proj: Value,
    pub(super) vids: Vec<Value>,
    pub(super) lang: [u8; 3],
    lang_name: String,
    /// options d'encodage communes a toutes les videos
    pub(super) eopts: EncodeOpts,
    pub(super) title: String,
    /// menus rejoues en boucle, meme avec un fond fixe
    pub(super) looping: bool,
    /// duree des fonds fixes (s)
    pub(super) fond_s: f64,
    /// dossier du cache d'encodage (`None` : pas de cache)
    pub(super) cache_dir: Option<PathBuf>,
}

impl Settings {
    pub(super) fn read(project_path: &Path) -> Result<Settings> {
        let base = std::fs::canonicalize(project_path).unwrap_or_else(|_| project_path.to_path_buf());
        let base = base.parent().map(Path::to_path_buf).unwrap_or_default();
        let proj = json::parse(&std::fs::read_to_string(project_path)?).map_err(|e| Error::Format(e.to_string()))?;
        let vids = proj.get("videos").and_then(Value::as_array).ok_or_else(|| Error::Format(tr("“videos” field (list) missing").into()))?.to_vec();
        if !(1..=MAX_VIDEOS).contains(&vids.len()) {
            return bad(trf!("1 to {} videos expected, {} given", MAX_VIDEOS, vids.len()));
        }
        let lang_name = proj.get("language").and_then(Value::as_str).unwrap_or("und").to_string();
        let lang: [u8; 3] = lang_name.as_bytes().try_into().map_err(|_| Error::Format(trf!("language “{}”: 3 letters expected (e.g. fra)", lang_name)))?;
        let mut s = Settings { base, vids, lang, lang_name, eopts: EncodeOpts::default(), title: String::new(), looping: false, fond_s: 5.0, cache_dir: None, proj };
        s.eopts = s.encode_opts()?;
        s.title = s.proj.get("title").and_then(Value::as_str).unwrap_or("Menu").to_string();
        s.looping = s.menu_flag("loop").unwrap_or(false);
        s.fond_s = s.menu("background_seconds").and_then(Value::as_f64).unwrap_or(5.0);
        s.cache_dir = s.menu_flag("use_cache").unwrap_or(true).then(|| s.base.join(".cache_bdauthor"));
        Ok(s)
    }

    fn encode_opts(&self) -> Result<EncodeOpts> {
        let mut o = EncodeOpts::default();
        if let Some(c) = get_usize(self.encoding("crf"), "encodage.crf")? { o.crf = c as u32; }
        if let Some(c) = get_usize(self.encoding("maxrate"), "encodage.maxrate")? { o.maxrate = c as u32; }
        if let Some(c) = get_usize(self.encoding("keyint"), "encodage.keyint")? { o.keyint = c as u32; }
        if let Some(s) = self.encoding("preset").and_then(Value::as_str) { o.preset = s.to_string(); }
        if let Some(s) = self.encoding("audio_bitrate").and_then(Value::as_str) { o.audio_bitrate = s.to_string(); }
        o.normalize_audio = self.encoding_flag("normalize_audio");
        // encodeur video : reglage de l'application (detection a la demande dans les reglages)
        (o.encoder, o.encoder_interlaced) = crate::hwenc::video_encoder();
        Ok(o)
    }

    fn encoding(&self, key: &str) -> Option<&Value> { self.proj.get("encoding").and_then(|c| c.get(key)) }
    pub(super) fn encoding_flag(&self, key: &str) -> bool { self.encoding(key).and_then(Value::as_bool).unwrap_or(false) }
    pub(super) fn menu(&self, key: &str) -> Option<&Value> { self.proj.get("menu").and_then(|c| c.get(key)) }
    pub(super) fn menu_flag(&self, key: &str) -> Option<bool> { self.menu(key).and_then(Value::as_bool) }
    /// Fichier regle dans la partie « menu » (absent ou vide : `None`).
    pub(super) fn menu_file(&self, key: &str) -> Option<PathBuf> { self.menu(key).and_then(Value::as_str).filter(|f| !f.is_empty()).map(|f| self.path(f)) }

    /// Chemin complet d'un fichier du projet.
    pub(super) fn path(&self, f: &str) -> PathBuf {
        let q = Path::new(f);
        if q.is_absolute() { q.to_path_buf() } else { self.base.join(q) }
    }
    /// Fichier de la video `i`, tel qu'ecrit dans le projet, et son chemin complet.
    pub(super) fn video_file(&self, i: usize) -> Result<&str> {
        self.vids[i].get("file").and_then(Value::as_str).ok_or_else(|| Error::Format(tr("video without “file” field").into()))
    }
    pub(super) fn video_path(&self, i: usize) -> Result<PathBuf> { self.video_file(i).map(|f| self.path(f)) }
    /// Titre de la video `i` (a defaut, le nom de son fichier).
    pub(super) fn video_title(&self, i: usize) -> String {
        let v = &self.vids[i];
        v.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
            Path::new(v.get("file").and_then(Value::as_str).unwrap_or("")).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        })
    }

    /// Mise en page du projet, si elle existe.
    pub(super) fn designs(&self) -> Result<Option<Designs>> {
        self.proj.get("layout").map(|v| Designs::from_value(v).map_err(|e| Error::Format(trf!("layout: {}", e)))).transpose()
    }

    /// Arrete la construction si la mise en page (menu principal et pop-up) a des erreurs.
    pub(super) fn check_layout(&self, env: &mut BuildEnv) -> Result<()> {
        let Some(ds) = self.designs()? else { return Ok(()) };
        let n = self.vids.len();
        let mut errs = page_errors(&ds.free, n, &mut |_| {});
        errs.extend(popup_errors(&ds, n));
        if errs.is_empty() { Ok(()) } else { layout_failure(&errs, &mut *env.log) }
    }
}

/// Erreurs des pages du menu principal ; les simples avertissements vont a `warn`.
pub(super) fn page_errors(pages: &[PageDesign], n: usize, warn: &mut dyn FnMut(&str)) -> Vec<String> {
    let np = pages.len();
    let mut errs = Vec::new();
    for (k, d) in pages.iter().enumerate() {
        for pr in d.validate(k, np, n) {
            let m = trf!("page {}: {}", k + 1, pr.msg);
            if pr.error { errs.push(m) } else { warn(&m) }
        }
        for pr in d.check_targets(&|t| match t { Target::Main(q) => q < np, Target::Video(v) => v < n, Target::Stay(e) | Target::Audio(_, e) => e.map_or(true, |q| q < np) }) {
            errs.push(trf!("page {}: {}", k + 1, pr.msg));
        }
    }
    errs
}

/// Pistes de sous-titres et pistes audio des videos, numerotees par langue.
pub(super) struct Tracks {
    /// langues du projet, dans l'ordre : le rang est le numero de piste de sous-titres
    pub(super) lang_ids: Vec<u32>,
    /// sous-titres tels que regles sur chaque video
    pub(super) subs: Vec<Vec<crate::subtitle::SubTrackCfg>>,
    /// les memes ranges par langue ; `None` sans liste de langues ou sans sous-titres
    pub(super) sub_slots: Option<Vec<Vec<SubSlot>>>,
    pub(super) audio: Option<crate::audio::AudioPlan>,
}

impl Tracks {
    pub(super) fn read(job: &Settings, env: &mut BuildEnv) -> Result<Tracks> {
        // langues de sous-titres du projet : le rang d'une langue est son numero de piste dans toutes les videos
        let languages = crate::subtitle::languages_from_value(job.proj.get("languages")).map_err(Error::Format)?;
        if languages.len() > crate::film::MAX_SUB_TRACKS {
            return bad(trf!("{} subtitle languages: {} at most", languages.len(), crate::film::MAX_SUB_TRACKS));
        }
        let subs: Vec<Vec<crate::subtitle::SubTrackCfg>> = job.vids.iter().map(|v| crate::subtitle::tracks_from_value(v.get("subtitles")).map_err(Error::Format)).collect::<Result<_>>()?;
        let sub_slots = if languages.is_empty() { None } else { Some(slot_tracks(&languages, &subs)?).filter(|(_, used)| *used > 0).map(|(s, _)| s) };
        // pistes audio : meme regle de numerotation par langue (les langues audio viennent de la meme liste)
        let all_audio: Vec<Vec<crate::audio::AudioTrackCfg>> = job.vids.iter().map(|v| crate::audio::tracks_from_value(v.get("audio_tracks")).map_err(Error::Format)).collect::<Result<_>>()?;
        if languages.is_empty() && all_audio.iter().any(|t| !t.is_empty()) {
            return bad(tr("audio tracks configured but no language in the project's language list (menu Edit > Subtitle languages)"));
        }
        let audio = crate::audio::plan_audio(&languages, &job.lang_name, &all_audio).map_err(Error::Format)?;
        // langues audio absentes de certaines videos : ces videos gardent leur propre langue quand on choisit celle-ci
        if let Some(pl) = &audio {
            for (i, va) in pl.videos.iter().enumerate() {
                let missing: Vec<&str> = pl.slots.iter().filter(|id| !va.ids.contains(id)).filter_map(|id| languages.iter().find(|l| l.id == *id)).map(|l| l.name.as_str()).collect();
                if !missing.is_empty() { (env.log)(&trf!("note: video {} has no audio track in {}: when this language is chosen, it plays in its own language", i + 1, missing.join(", "))); }
            }
        }
        Ok(Tracks { lang_ids: languages.iter().map(|l| l.id).collect(), subs, sub_slots, audio })
    }

    /// Langues audio (identifiants) de la video `v`, dans l'ordre de ses pistes ; vide sans piste configuree.
    pub(super) fn audio_ids(&self, v: usize) -> &[u32] {
        self.audio.as_ref().and_then(|pl| pl.videos.get(v)).map_or(&[], |va| va.ids.as_slice())
    }
    /// Au moins une video a-t-elle de l'audio dans cette langue ?
    pub(super) fn has_audio(&self, id: u32) -> bool { self.audio.as_ref().is_some_and(|pl| pl.slots.contains(&id)) }
}

/// Pistes de sous-titres d'une video, rangees par numero de piste : `cfg[k]` est la piste k (`None` : piste vide, gardee pour que
/// chaque langue ait le meme numero dans toutes les videos) avec son code de langue.
pub(super) type SubSlot = (Option<crate::subtitle::SubTrackCfg>, [u8; 3]);

fn get_usize(v: Option<&Value>, what: &str) -> Result<Option<usize>> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_i64().filter(|n| *n >= 0).map(|n| Some(n as usize)).ok_or_else(|| Error::Format(trf!("{}: positive integer expected", what))),
    }
}

/// Pistes de sous-titres de chaque video quand le projet a une liste de langues : la piste k de chaque video est la langue de rang k
/// de la liste (piste vide si la video n'a pas cette langue), jusqu'a la derniere langue utilisee par une video.
/// Retourne aussi le nombre de pistes ainsi creees dans chaque video (0 : aucune video n'a de sous-titres).
fn slot_tracks(langs: &[crate::subtitle::Language], all: &[Vec<crate::subtitle::SubTrackCfg>]) -> Result<(Vec<Vec<SubSlot>>, usize)> {
    let mut used = 0usize;
    for (i, tracks) in all.iter().enumerate() {
        for (k, t) in tracks.iter().enumerate() {
            let Some(rank) = langs.iter().position(|l| l.id == t.lang_id) else {
                return bad(trf!("video {}, subtitles {}: language to choose from the project's language list", i + 1, k + 1));
            };
            if tracks[..k].iter().any(|o| o.lang_id == t.lang_id) {
                return bad(trf!("video {}, subtitles {}: the language “{}” is already used by another track of this video", i + 1, k + 1, langs[rank].name));
            }
            used = used.max(rank + 1);
        }
    }
    let out = all.iter().map(|tracks| {
        (0..used).map(|rank| (tracks.iter().find(|t| t.lang_id == langs[rank].id).cloned(), langs[rank].code_bytes())).collect()
    }).collect();
    Ok((out, used))
}
