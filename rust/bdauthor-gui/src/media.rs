//! Ce que l'interface sait des fichiers du projet.
use crate::*;

/// Ce qui a ete lu dans les fichiers du projet (durees, pistes, images), et le thread qui les lit.
pub(crate) struct Media {
    pub(crate) durations: HashMap<String, f64>,
    /// videos dont la duree n'a pas pu etre lue (fichier absent ou illisible)
    pub(crate) probe_failed: HashSet<String>,
    /// (hauteur, cadence) de chaque video sondee
    pub(crate) video_sizes: HashMap<String, (u32, f64)>,
    pub(crate) sub_probes: subs_ui::Probes,
    pub(crate) audio_probes: audio_ui::AudioProbes,
    /// images entieres des videos (widget « Image de la video »), par (fichier, instant en ms)
    pub(crate) frames: HashMap<(String, i64), Arc<RgbaImage>>,
    pub(crate) thumbs: HashMap<(String, i64), Arc<RgbaImage>>,
    pub(crate) requested: HashSet<String>,
    pub(crate) worker: Option<editor_ui::Worker>,
}

impl Default for Media {
    fn default() -> Self {
        Media {
            durations: HashMap::new(),
            probe_failed: HashSet::new(),
            video_sizes: HashMap::new(),
            sub_probes: HashMap::new(),
            audio_probes: HashMap::new(),
            frames: HashMap::new(),
            thumbs: HashMap::new(),
            requested: HashSet::new(),
            worker: None,
        }
    }
}
