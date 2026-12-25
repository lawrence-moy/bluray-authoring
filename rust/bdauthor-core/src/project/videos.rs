//! Encodage des videos : copie ou debit cible, pistes audio, cache, repli sur x264, sous-titres.
use super::settings::{Settings, SubSlot, Tracks};
use super::{add_clip, bad, fnv1a, is_clip, BuildEnv, Result};
use crate::audio::{AudioFormat, AudioSource, AudioTrackCfg, LpcmChannels};
use crate::disc::DiscWriter;
use crate::ffmpeg::{self, EncodeOpts, Error, Tools};
use crate::hwenc::VideoEncoder;
use crate::i18n::tr;
use crate::json::Value;
use crate::m2ts::Source;
use crate::trf;
use crate::tsclip::ClipScan;
use std::path::{Path, PathBuf};

/// Videos sur le disque (une entree par video dans chaque liste).
#[derive(Default)]
pub(super) struct Videos {
    pub(super) scans: Vec<ClipScan>,
    /// duree des sources (s)
    pub(super) durations: Vec<f64>,
    /// flux de sous-titres declares : (PID, langue)
    pub(super) pg: Vec<Vec<(u16, [u8; 3])>>,
    pub(super) audio_langs: Vec<Vec<[u8; 3]>>,
}

/// Copie sans reencodage (par video) et debit cible, decides avant tout encodage.
pub(super) struct Rates { copy: Vec<Option<ffmpeg::StreamRate>>, target_kbps: Option<u32> }

/// Decide de la copie et du debit cible d'apres l'etat de chaque video et la place du disque.
pub(super) fn choose_rates(job: &Settings, tracks: &Tracks, env: &mut BuildEnv) -> Result<Rates> {
    let mut rates = Rates { copy: vec![None; job.vids.len()], target_kbps: None };
    let (fill, copy_ok) = (job.encoding_flag("fill_disc"), job.encoding_flag("copy_if_conforming"));
    if !fill && !copy_ok { return Ok(rates); }
    let infos: Vec<Option<ffmpeg::VideoInfo>> = (0..job.vids.len()).map(|i| job.video_path(i).ok().and_then(|f| ffmpeg::probe(env.tools, &f).ok())).collect();
    if copy_ok { rates.copy = conforming_videos(job, &infos, env)?; }
    if fill { rates.target_kbps = Some(fill_target(job, tracks, &infos, &rates.copy, env)?); }
    Ok(rates)
}

/// Videos dont le flux peut etre recopie tel quel.
fn conforming_videos(job: &Settings, infos: &[Option<ffmpeg::VideoInfo>], env: &mut BuildEnv) -> Result<Vec<Option<ffmpeg::StreamRate>>> {
    let mut copy = vec![None; job.vids.len()];
    for (i, v) in job.vids.iter().enumerate() {
        let Some(info) = &infos[i] else { continue };
        if v.get("exact_chapters").and_then(Value::as_bool) == Some(true) {
            (env.log)(&trf!("video {}: re-encoding needed (exact chapters need a key frame at each chapter)", i + 1));
            continue;
        }
        (env.log)(&trf!("video {}: checking whether the video stream can be copied as is ...", i + 1));
        match ffmpeg::check_copy(env.tools, &job.video_path(i)?, info, job.eopts.maxrate, env.cancel)? {
            Ok(r) => {
                (env.log)(&trf!("   conforming: {} kb/s on average, {} kb/s at peak", format!("{:.0}", r.avg_kbps), format!("{:.0}", r.peak_kbps)));
                copy[i] = Some(r);
            }
            Err(why) => (env.log)(&trf!("   re-encoding needed: {}", why.join("; "))),
        }
    }
    Ok(copy)
}

/// Debit video (kb/s) qui remplit le disque choisi.
fn fill_target(job: &Settings, tracks: &Tracks, infos: &[Option<ffmpeg::VideoInfo>], copy: &[Option<ffmpeg::StreamRate>], env: &mut BuildEnv) -> Result<u32> {
    let iso = crate::iso::IsoSettings::from_value(job.proj.get("iso")).map_err(Error::Format)?;
    let (disc, capacity) = crate::iso::CAPACITIES[iso.capacity.min(crate::iso::CAPACITIES.len() - 1)];
    let abr = crate::fill::parse_kbps(&job.eopts.audio_bitrate);
    let (mut audio, mut copied, mut secs) = (0u64, 0u64, 0.0f64);
    for (i, info) in infos.iter().enumerate() {
        let d = info.as_ref().map_or(0.0, |x| x.duration_s);
        match tracks.audio.as_ref().map(|pl| &pl.videos[i].tracks).filter(|t| !t.is_empty()) {
            Some(tracks) => {
                let src = job.video_path(i).unwrap_or_default();
                for t in tracks {
                    let mut t = t.clone();
                    if let AudioSource::File(f) = &mut t.source { *f = job.path(f).to_string_lossy().into_owned(); }
                    audio += crate::fill::audio_bytes(track_kbps(env.tools, &src, &t, abr), 1, d);
                }
            }
            None => audio += crate::fill::audio_bytes(abr, 1, d),
        }
        match &copy[i] { Some(r) => copied += r.bytes, None => secs += d }
    }
    let plan = crate::fill::fill_bitrate(&crate::fill::FillInput {
        capacity, margin_pct: iso.margin, reserve: crate::fill::menu_reserve_bytes(job.vids.len()), audio_bytes: audio, copied_bytes: copied,
        encode_seconds: secs, cap_kbps: job.eopts.maxrate / 10 * 9,
    }).map_err(Error::Format)?;
    (env.log)(&crate::fill::describe(&plan, disc));
    Ok(plan.kbps)
}

/// Encode (ou recopie, ou prend dans le cache) chaque video et l'ajoute au disque : clips 0..n-1.
pub(super) fn encode_videos(job: &Settings, tracks: &Tracks, rates: &Rates, tmp: &Path, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<Videos> {
    // part de chaque video dans la progression : selon sa duree (une longue video avance moins vite qu'une courte)
    let weights: Vec<f64> = (0..job.vids.len()).map(|i| {
        let w = job.video_path(i).ok().and_then(|f| ffmpeg::probe(env.tools, &f).ok()).map_or(1.0, |i| i.duration_s.max(1.0));
        // une video recopiee ne coute presque rien ; un encodage a debit cible dure deux passes
        if rates.copy[i].is_some() { w * 0.03 } else if rates.target_kbps.is_some() { w * 1.3 } else { w }
    }).collect();
    let total_w: f64 = weights.iter().sum::<f64>().max(1e-6);
    if job.eopts.encoder != VideoEncoder::X264 {
        (env.log)(&trf!("video encoder: {}", tr(job.eopts.encoder.label())));
        if rates.target_kbps.is_some() { (env.log)(tr("   “fill the disc” mode: the videos are encoded by x264 (two passes)")); }
    }
    let mut out = Videos::default();
    // un encodeur materiel qui a rendu un flux non conforme n'est plus essaye pour les videos suivantes
    let mut hw_refused = false;
    for i in 0..job.vids.len() {
        let name = job.video_file(i)?;
        (env.log)(&trf!("[{}/{}] encoding {} ...", i + 1, job.vids.len(), name));
        let src = job.path(name);
        let info = ffmpeg::probe(env.tools, &src)?;
        let audio = video_audio(job, tracks, i, &src, env)?;
        let opts = video_opts(job, rates, i, &src, &info, &audio, hw_refused, env)?;
        let before: f64 = weights[..i].iter().sum();
        let span = (before / total_w * 0.85, (before + weights[i]) / total_w * 0.85);
        let mut one = OneVideo { job, src: &src, info: &info, audio, opts, target_kbps: rates.target_kbps, span };
        let clip = match one.cached()? {
            Some(f) => { (env.log)(tr("   (already encoded: cache)")); f }
            None => one.encode(&mut hw_refused, files, env)?,
        };
        let audio_langs = one.audio.langs;
        // sous-titres PGS : ajoutes par remuxage du clip encode (le cache ne contient pas les sous-titres)
        let with_subs = files.work_path("sous_titres.m2ts");
        let (cfg, keep_empty) = video_subtitles(tracks, i)?;
        let pg = if cfg.is_empty() { Vec::new() } else {
            add_subtitles(env, &src, &job.base, &cfg, keep_empty, &audio_langs, tmp, &clip, &with_subs, i + 1, info.fps())?
        };
        let pg_langs: Vec<[u8; 3]> = pg.iter().map(|x| x.1).collect();
        let sc = add_clip(files, i as u32, if with_subs.exists() { &with_subs } else { &clip }, &audio_langs, &pg_langs)?;
        // sans cache, le clip d'avant les sous-titres ne sert plus
        let _ = std::fs::remove_file(files.work_path("clip.m2ts"));
        out.scans.push(sc);
        out.durations.push(info.duration_s);
        out.pg.push(pg);
        out.audio_langs.push(audio_langs);
    }
    Ok(out)
}

/// Pistes audio d'une video (chemins complets), leurs langues, et leur signature pour la cle du cache.
struct VideoTracks { tracks: Vec<AudioTrackCfg>, langs: Vec<[u8; 3]>, sig: String }

/// Sans piste choisie : la premiere piste du fichier, dans la langue du disque.
fn default_audio(job: &Settings) -> VideoTracks {
    VideoTracks { tracks: Vec::new(), langs: vec![job.lang], sig: if job.eopts.normalize_audio { "N".to_string() } else { String::new() } }
}

/// Clip d'un film sans reglage propre (sequence d'ouverture), pris dans le cache ou encode comme les videos du disque : volume
/// normalise si le projet le demande, x264 si l'encodeur materiel echoue.
pub(super) fn film_clip(job: &Settings, src: &Path, info: &ffmpeg::VideoInfo, span: (f64, f64), files: &DiscWriter, env: &mut BuildEnv) -> Result<PathBuf> {
    let mut one = OneVideo { job, src, info, audio: default_audio(job), opts: job.eopts.clone(), target_kbps: None, span };
    match one.cached()? { Some(f) => Ok(f), None => one.encode(&mut false, files, env) }
}

fn video_audio(job: &Settings, tracks: &Tracks, i: usize, src: &Path, env: &BuildEnv) -> Result<VideoTracks> {
    let normalize = job.eopts.normalize_audio;
    let Some(pl) = &tracks.audio else {
        return Ok(default_audio(job));
    };
    let mut t = pl.videos[i].tracks.clone();
    for x in &mut t {
        if let AudioSource::File(f) = &mut x.source {
            let full = job.path(f);
            if !full.is_file() { return bad(trf!("video {}, audio track: file not found ({})", i + 1, f)); }
            *f = full.to_string_lossy().into_owned();
        }
    }
    // LPCM a canaux plafonnes : rien a mixer si la source a deja assez peu de canaux (cle de cache inchangee)
    for x in t.iter_mut().filter(|x| x.format.is_lpcm() && x.lpcm_channels != LpcmChannels::Source) {
        let src_ch = probe_track(env.tools, src, x).map_or(0, |s| s.channels);
        if src_ch != 0 && src_ch <= x.lpcm_channels.max().unwrap_or(u32::MAX) { x.lpcm_channels = LpcmChannels::Source; }
    }
    // volume normalise : reglage de la piste, sinon celui du projet (jamais pour une piste recopiee telle quelle)
    for x in &mut t { x.normalize = Some(x.normalize.unwrap_or(normalize) && !x.format.is_copy()); }
    let langs = pl.videos[i].langs.clone();
    let sig = audio_signature(&t, &langs);
    Ok(VideoTracks { tracks: t, langs, sig })
}

/// Options d'encodage de la video `i` : chapitres exacts, copie, encodeur, et debit laisse par l'audio (dont les copies sont
/// verifiees ici).
#[allow(clippy::too_many_arguments)]
fn video_opts(job: &Settings, rates: &Rates, i: usize, src: &Path, info: &ffmpeg::VideoInfo, audio: &VideoTracks, hw_refused: bool, env: &mut BuildEnv) -> Result<EncodeOpts> {
    let v = &job.vids[i];
    let mut eopts = job.eopts.clone();
    // chapitres exacts : une image cle IDR a chaque chapitre (les reperes tombent alors sur l'image choisie)
    if v.get("exact_chapters").and_then(Value::as_bool) == Some(true) { eopts.force_keys = chapter_times(v, info.duration_s); }
    if rates.copy[i].is_some() { eopts.copy_video = true; } else { eopts.video_kbps = rates.target_kbps; }
    if hw_refused { eopts.encoder = VideoEncoder::X264; }
    if eopts.encoder != VideoEncoder::X264 && !eopts.copy_video && eopts.video_kbps.is_none() {
        let tg = ffmpeg::pick_target_scan(info.width, info.height, info.fps(), info.interlaced().then(|| info.top_first()));
        if !eopts.uses_hw(tg.scan) {
            (env.log)(&trf!("   target {}: encoded by x264 (the hardware encoder was not found able to code interlaced video)", tg.label));
        }
    }
    let copy_checks: [(AudioFormat, fn(&Tools, &Path, &AudioTrackCfg) -> std::result::Result<(), String>); 3] =
        [(AudioFormat::Ac3Copy, check_ac3_copy), (AudioFormat::DtsCopy, check_dts_copy), (AudioFormat::TruehdCopy, check_truehd_copy)];
    for (format, check) in copy_checks {
        for t in audio.tracks.iter().filter(|t| t.format == format) {
            if let Err(why) = check(env.tools, src, t) { return bad(trf!("video {}: an audio track cannot be copied: {}", i + 1, why)); }
        }
    }
    // LPCM 96 kHz d'une source a 48 kHz ou moins : plus lourd, sans rien gagner (on le signale seulement)
    for t in audio.tracks.iter().filter(|t| t.rate() == 96_000) {
        if let Some(s) = probe_track(env.tools, src, t).filter(|s| s.sample_rate != 0 && s.sample_rate < 96_000) {
            (env.log)(&trf!("   video {}: an audio track is at {} Hz; in 96 kHz LPCM it only gets heavier, with no quality gained", i + 1, s.sample_rate));
        }
    }
    // audio sans perte : le debit du clip (video + audio) ne doit pas depasser ce que le multiplexage sait porter
    if audio.tracks.iter().any(|t| t.format.is_heavy()) {
        let abr = crate::fill::parse_kbps(&eopts.audio_bitrate);
        let audio_kbps: u32 = audio.tracks.iter().map(|t| track_kbps(env.tools, src, t, abr)).sum();
        let room = crate::vmux::MUX_BUDGET_KBPS.saturating_sub(audio_kbps);
        if room < 8000 { return bad(trf!("video {}: the audio tracks ({} kb/s) leave too little room for the video; use fewer or lighter lossless tracks", i + 1, audio_kbps)); }
        if eopts.maxrate > room && eopts.video_kbps.map_or(true, |k| k > room) {
            (env.log)(&trf!("   video {}: audio {} kb/s, so the video peak rate is limited to {} kb/s", i + 1, audio_kbps, room));
            eopts.maxrate = room;
        }
    }
    Ok(eopts)
}

/// Une video a encoder et ses options.
struct OneVideo<'a> {
    job: &'a Settings,
    src: &'a Path,
    info: &'a ffmpeg::VideoInfo,
    audio: VideoTracks,
    opts: EncodeOpts,
    target_kbps: Option<u32>,
    /// part de la progression globale (debut, fin)
    span: (f64, f64),
}

impl OneVideo<'_> {
    fn cache_key(&self, opts: &EncodeOpts) -> Result<String> { cache_key(self.src, self.job.lang, opts, self.info, &self.audio.sig) }

    /// Clip deja encode avec ces options.
    fn cached(&self) -> Result<Option<PathBuf>> {
        let Some(d) = &self.job.cache_dir else { return Ok(None) };
        // avec un encodeur materiel, un encodage x264 deja en cache convient aussi (il est conforme)
        let mut keys = vec![self.cache_key(&self.opts)?];
        if self.opts.encoder != VideoEncoder::X264 {
            keys.push(self.cache_key(&EncodeOpts { encoder: VideoEncoder::X264, ..self.opts.clone() })?);
        }
        Ok(keys.iter().map(|k| d.join(format!("{k}.m2ts"))).find(|f| is_clip(f)))
    }

    /// Volume normalise en deux passes : mesure de chaque piste avant l'encodage (inutile quand le cache sert).
    fn measure(&mut self, env: &mut BuildEnv) -> Result<()> {
        for (k, x) in self.audio.tracks.iter_mut().enumerate().filter(|(_, x)| x.normalize == Some(true)) {
            (env.log)(&trf!("   measuring the volume of audio track {} ...", k + 1));
            let (path, index) = match &x.source {
                AudioSource::Embedded(n) => (self.src.to_path_buf(), *n),
                AudioSource::File(f) => (PathBuf::from(f), 0),
            };
            x.measured = measure_or_log(env, &path, index, &x.mix_filters())?;
        }
        if self.audio.tracks.is_empty() && self.job.eopts.normalize_audio && self.info.has_audio {
            (env.log)(tr("   measuring the volume of the audio ..."));
            let pre = AudioTrackCfg { normalize: Some(true), ..AudioTrackCfg::embedded(0, "und") }.mix_filters();
            self.opts.audio_loudness = measure_or_log(env, self.src, 0, &pre)?;
        }
        Ok(())
    }

    fn make(&self, out: &Path, env: &mut BuildEnv) -> Result<crate::film::FilmStats> {
        let (lo, hi) = self.span;
        let progress = &mut *env.progress;
        crate::film::make_film_file(env.tools, self.src, &self.audio.langs, &self.audio.tracks, &self.opts, None, &mut |f| progress(lo + (hi - lo) * f), env.cancel, out)
    }

    /// Encode le clip (dans le cache s'il y en a un). Une copie qui echoue est reencodee ; un encodeur materiel qui echoue est
    /// remplace par x264, pour cette video et les suivantes (`hw_refused`).
    fn encode(&mut self, hw_refused: &mut bool, files: &DiscWriter, env: &mut BuildEnv) -> Result<PathBuf> {
        self.measure(env)?;
        // avec un cache, le clip y est ecrit directement ; son nom definitif depend de l'encodeur finalement retenu
        let made = match &self.job.cache_dir {
            Some(d) => { std::fs::create_dir_all(d)?; d.join(format!("encodage_{}.m2ts.tmp", std::process::id())) }
            None => files.work_path("clip.m2ts"),
        };
        let st = match self.make(&made, env) {
            // la copie n'a pas donne un flux utilisable : on reencode la video normalement
            Err(e) if self.opts.copy_video && !matches!(e, Error::Cancelled) => {
                (env.log)(&trf!("   the copy failed ({}): re-encoding the video instead", e));
                self.opts.copy_video = false;
                self.opts.video_kbps = self.target_kbps;
                self.make(&made, env)?
            }
            // encodeur materiel : echec ou flux non conforme -> x264
            Err(e) if self.opts.encoder != VideoEncoder::X264 && !matches!(e, Error::Cancelled) => {
                (env.log)(&trf!("   {}: {}; encoded again by x264", tr(self.opts.encoder.label()), e));
                *hw_refused = true;
                self.opts.encoder = VideoEncoder::X264;
                self.make(&made, env)?
            }
            r => r?,
        };
        (env.log)(&trf!("   {}: {} frames, {} audio frames", st.cible, st.images, st.trames_audio));
        let Some(d) = &self.job.cache_dir else { return Ok(made) };
        let f = d.join(format!("{}.m2ts", self.cache_key(&self.opts)?));
        std::fs::rename(&made, &f)?;
        Ok(f)
    }
}

/// Pistes de sous-titres de la video `i`, et s'il faut garder les pistes vides : avec une liste de langues, toutes les videos ont
/// les memes pistes (vides au besoin), un meme numero = une meme langue.
fn video_subtitles(tracks: &Tracks, i: usize) -> Result<(Vec<SubSlot>, bool)> {
    if let Some(s) = &tracks.sub_slots { return Ok((s[i].clone(), true)); }
    let cfg = tracks.subs[i].iter().enumerate().map(|(k, t)| {
        let tl: [u8; 3] = t.lang.as_bytes().try_into().map_err(|_| Error::Format(trf!("video {}, subtitles {}: invalid language", i + 1, k + 1)))?;
        Ok((Some(t.clone()), tl))
    }).collect::<Result<_>>()?;
    Ok((cfg, false))
}

/// Instants des chapitres manuels d'une video du projet (hors 0), pour les images cles forcees.
fn chapter_times(v: &Value, duration: f64) -> Vec<f64> {
    let mut t: Vec<f64> = v.get("chapters").and_then(Value::as_array).unwrap_or(&[]).iter()
        .filter_map(|c| match c { Value::Obj(_) => c.get("t").and_then(Value::as_f64), _ => c.as_f64() })
        .filter(|t| *t > 0.0 && *t < duration).collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    t.dedup();
    t
}

/// Resume des reglages audio d'une video pour la cle du cache d'encodage.
/// Piste source d'une piste du disque, d'apres ffprobe (`None` si illisible). `src` : la video (pistes numerotees) ; une piste en
/// fichier a son propre chemin.
fn probe_track(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> Option<ffmpeg::AudioStreamInfo> {
    let (path, index) = match &t.source {
        crate::audio::AudioSource::Embedded(n) => (src.to_path_buf(), *n),
        crate::audio::AudioSource::File(f) => (PathBuf::from(f), 0),
    };
    ffmpeg::list_audio_streams(tools, &path).ok()?.into_iter().find(|s| s.index == index)
}

/// Debit (kb/s) du flux audio d'une piste sur le disque : AC-3 au debit de la piste ou du projet, LPCM selon les canaux de la
/// source (6 si la source est illisible : estimation prudente), copie au debit de la source.
fn track_kbps(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg, ac3_kbps: u32) -> u32 {
    use crate::audio::AudioFormat::*;
    if matches!(t.format, Ac3 | Ac3Surround) { return t.kbps(2, 0, ac3_kbps); }
    let info = probe_track(tools, src, t);
    let channels = info.as_ref().map_or(6, |s| s.channels.clamp(1, 8));
    let source_kbps = info.as_ref().map_or(0, |s| if t.format == DtsCopy { s.dts_kbps() } else { (s.bit_rate + 500) / 1000 });
    t.kbps(channels, source_kbps, ac3_kbps)
}

/// Mesure du volume d'une piste ; une mesure impossible n'arrete pas la generation (normalisation en une seule passe).
fn measure_or_log(env: &mut BuildEnv, path: &Path, index: u32, pre: &[String]) -> Result<Option<crate::audio::Loudness>> {
    match ffmpeg::measure_loudness(env.tools, path, index, pre, env.cancel) {
        Ok(None) => { (env.log)(tr("   (silent or unmeasurable audio: single-pass normalization)")); Ok(None) }
        Ok(m) => Ok(m),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(e) => { (env.log)(&trf!("   volume measurement failed ({}): single-pass normalization", e)); Ok(None) }
    }
}

/// Une piste en « copie » doit etre de l'AC-3 acceptable sur un disque Blu-ray : renvoie la raison du refus sinon.
fn check_ac3_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "ac3" { return Err(trf!("the source track is “{}”, not Dolby Digital (AC-3)", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 { return Err(trf!("the source track is at {} Hz; 48000 Hz is required", s.sample_rate)); }
    if s.channels > 6 { return Err(trf!("the source track has {} channels; 6 at most", s.channels)); }
    if s.bit_rate > crate::audio::AC3_MAX_KBPS * 1000 { return Err(trf!("the source track is at {} kb/s; {} kb/s at most", (s.bit_rate + 500) / 1000, crate::audio::AC3_MAX_KBPS)); }
    Ok(())
}

/// Une piste DTS en « copie » doit etre a 48 kHz (le coeur DTS est lu par tous les lecteurs ; l'extension HD l'accompagne).
fn check_dts_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "dts" { return Err(trf!("the source track is “{}”, not DTS", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 { return Err(trf!("the source track is at {} Hz; 48000 Hz is required", s.sample_rate)); }
    if s.channels > 8 { return Err(trf!("the source track has {} channels; 8 at most", s.channels)); }
    Ok(())
}

/// Une piste TrueHD en « copie » doit etre a 48 ou 96 kHz (le coeur AC-3 qui l'accompagne est encode a 48 kHz).
fn check_truehd_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "truehd" { return Err(trf!("the source track is “{}”, not Dolby TrueHD", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 && s.sample_rate != 96000 { return Err(trf!("the source track is at {} Hz; 48000 or 96000 Hz is required", s.sample_rate)); }
    if s.channels > 8 { return Err(trf!("the source track has {} channels; 8 at most", s.channels)); }
    Ok(())
}

fn audio_signature(tracks: &[crate::audio::AudioTrackCfg], langs: &[[u8; 3]]) -> String {
    let mut s = String::new();
    for t in tracks {
        match &t.source {
            crate::audio::AudioSource::Embedded(n) => s.push_str(&format!("e{n}")),
            crate::audio::AudioSource::File(f) => {
                let md = std::fs::metadata(f).ok();
                let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                s.push_str(&format!("f{}:{}:{}", f, md.map_or(0, |m| m.len()), mtime));
            }
        }
        // piste avancee : le son qui precede l'image est retire (les encodages d'avant commencaient sans image)
        s.push_str(&format!("@{}{};", t.offset_ms, if t.offset_ms < 0 { "c" } else { "" }));
        // l'AC-3 garde la signature d'avant (les caches existants restent valables)
        if t.format != crate::audio::AudioFormat::Ac3 { s.push_str(&format!("#{}", t.format.name())); }
        if t.bitrate != 0 { s.push_str(&format!("~{}", t.bitrate)); }
        if t.lpcm_channels != crate::audio::LpcmChannels::Source { s.push_str(&format!("%{}", t.lpcm_channels.name())); }
        if t.rate() != 48_000 { s.push_str(&format!("^{}", t.rate())); }
        if t.gain_db != 0.0 { s.push_str(&format!("*{:.2}", t.gain_db)); }
        if t.normalize == Some(true) { s.push_str("=N"); }
    }
    for l in langs { s.push_str(&String::from_utf8_lossy(l)); s.push(','); }
    s
}

/// `extra` : reglages audio propres a la video (pistes, langues) ; vide : meme cle qu'avant leur apparition.
fn cache_key(path: &Path, lang: [u8; 3], o: &EncodeOpts, info: &ffmpeg::VideoInfo, extra: &str) -> Result<String> {
    let md = std::fs::metadata(path)?;
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = format!("{}|{}|{}|{}|{}|{}|{}|{}|{}|v1", abs.display(), md.len(), mtime, String::from_utf8_lossy(&lang), o.crf, o.maxrate, o.keyint, o.audio_bitrate, o.preset);
    // cibles apparues apres la premiere version (PAL, entrelace) : cle differente, pour ne pas reprendre un ancien encodage ;
    // les autres cibles gardent leur cle (pas de reencodage inutile)
    let tg = ffmpeg::pick_target_scan(info.width, info.height, info.fps(), info.interlaced().then(|| info.top_first()));
    if !matches!(tg.label, "1080p" | "720p59.94" | "720p50" | "720p59.94 (cadence doublee)" | "720p24") {
        s.push_str(&format!("|cible={}", tg.label));
    }
    // image encadree de bandes noires, ou film large passe de 720 a 1080 lignes : les encodages d'avant (etires) ne servent plus
    if !info.fills_screen() || (info.width > 1440 && info.height <= 800) || info.rotation != 0 { s.push_str("|cadre"); }
    if !extra.is_empty() { s.push_str(&format!("|audio={extra}")); }
    // encodeur materiel : son encodage n'est pas celui de x264 (cle a part)
    if o.uses_hw(tg.scan) { s.push_str(&format!("|enc={}", o.encoder.name())); }
    // chapitres exacts : une image cle par chapitre, donc un encodage par liste d'instants
    if !o.force_keys.is_empty() { s.push_str(&format!("|cles={}", ffmpeg::force_keys_args(&o.force_keys).get(1).cloned().unwrap_or_default())); }
    // flux recopie ou debit cible : encodages differents du CRF (les cles sans ces options restent celles d'avant)
    if o.copy_video { s.push_str("|copie"); }
    if let Some(k) = o.video_kbps.filter(|_| !o.copy_video) { s.push_str(&format!("|kbps={k}")); }
    Ok(format!("{:016x}", fnv1a(s.as_bytes())))
}

/// Ajoute les pistes de sous-titres `cfg` au clip encode `m2ts` (remuxage dans le fichier `out`). Retourne les flux PG declares (PID, langue).
/// `keep_empty` : garde aussi les pistes sans replique affichable (numerotation par langues) ; sinon elles sont ignorees.
#[allow(clippy::too_many_arguments)]
fn add_subtitles(
    env: &mut BuildEnv, src: &Path, base: &Path, cfg: &[SubSlot], keep_empty: bool, audio_langs: &[[u8; 3]], tmp: &Path, m2ts: &Path, out: &Path, num: usize, video_fps: f64,
) -> Result<Vec<(u16, [u8; 3])>> {
    use crate::subtitle::{load_cues, shift, SubSource};
    let abs = |f: &str| -> PathBuf { let q = Path::new(f); if q.is_absolute() { q.to_path_buf() } else { base.join(q) } };
    let mut specs = Vec::new();
    for (k, (t, tl)) in cfg.iter().enumerate() {
        let Some(t) = t else {
            specs.push(crate::film::SubSpec { lang: *tl, cues: vec![], style: crate::subtitle::SubStyle::default() });
            continue;
        };
        if let Some(m) = t.problems().into_iter().next() { return bad(trf!("video {}, subtitles {}: {}", num, k + 1, m)); }
        let cues = match &t.source {
            SubSource::File(f) => crate::subtitle::load_cues_enc(&abs(f), t.fps.or(crate::subtitle::plausible_fps(video_fps)), t.charset, &t.lang).map_err(Error::Format)?,
            SubSource::Embedded(idx) => {
                let dst = tmp.join(format!("sous_titres_{num}_{idx}.srt"));
                ffmpeg::extract_subtitle_srt(env.tools, src, *idx, &dst)?;
                load_cues(&dst).map_err(Error::Format)?
            }
        };
        let cues = if t.strip_notes { crate::subtitle::strip_notes(&cues) } else { cues };
        let cues = if t.file_positions { cues } else { crate::subtitle::clear_positions(&cues) };
        let cues = if t.keep_format { cues } else { crate::subtitle::strip_format(&cues) };
        let mut style = t.style.clone();
        if !style.font.is_empty() {
            let c = abs(&style.font);
            if c.is_file() { style.font = c.to_string_lossy().into_owned(); }
        }
        specs.push(crate::film::SubSpec { lang: *tl, cues: shift(&cues, t.offset_ms), style });
    }
    let (enc, store) = crate::film::load_file(Source::M2tsFile(m2ts), &tmp.join("sous_titres.tampon"))?;
    let end = crate::film::video_ms(&enc)?;
    for (k, s) in specs.iter().enumerate() {
        let late = s.cues.len() - crate::subtitle::until(&s.cues, end).len();
        if late > 0 { (env.log)(&trf!("   subtitles {}: {} cue(s) after the end of the video ignored", k + 1, late)); }
    }
    let tracks = crate::film::encode_sub_tracks(&enc, &specs, env.renderer)?;
    let mut kept = Vec::new();
    for (k, t) in tracks.into_iter().enumerate() {
        if t.specs.is_empty() && cfg[k].0.is_some() {
            (env.log)(&trf!("   subtitles {}: no displayable cue{}", k + 1, if keep_empty { tr(" (empty track)") } else { tr(", track ignored") }));
        }
        if !t.specs.is_empty() {
            kept.push(t);
        } else if keep_empty {
            kept.push(crate::film::empty_sub_track(&enc, t.lang)?);
        }
    }
    let n_sets: usize = kept.iter().map(|t| t.specs.len()).sum();
    crate::film::mux_file(&store, &enc, audio_langs, &kept, out)?;
    (env.log)(&trf!("   {} subtitle track(s) added ({} segments)", kept.len(), n_sets));
    Ok(kept.iter().enumerate().map(|(k, t)| (crate::pgs::PG_PID0 + k as u16, t.lang)).collect())
}
