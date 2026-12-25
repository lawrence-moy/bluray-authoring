//! Du fichier video au clip .m2ts Blu-ray : ffmpeg (transcodage) puis lecture du TS produit et muxage — equivalent de la fin de `encode.py`.
use crate::ffmpeg::{self, EncodeOpts, Error, Result, Tools};
use crate::m2ts::{Pes, PesAssembler, Source};
use crate::mux::{PesSpec, PmtStream};
use crate::reader::*;
use crate::spool::{Blob, Cursor, Memory, Place, Span, Spool, Store};
use crate::tsclip::{nal_units, parse_psi};
use crate::trf;
use crate::vmux::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const START_PTS: i64 = 54_000_000; // 600 s, comme le film de reference

/// Dossier temporaire supprime a la destruction.
struct TempDir(PathBuf);
impl TempDir {
    fn new(parent: Option<&Path>) -> std::io::Result<Self> {
        let base = parent.map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let p = base.join(format!("bdauthor_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Decoupe un bloc de donnees AC3 en trames (sync 0B77, taille d'apres frmsizecod, 48 kHz).
pub fn ac3_frames(payload: &[u8]) -> PResult<Vec<&[u8]>> {
    let (mut out, mut pos) = (Vec::new(), 0usize);
    while pos + 7 <= payload.len() {
        if payload[pos..pos + 2] != [0x0b, 0x77] {
            return err("synchro AC3 absente");
        }
        if payload[pos + 4] >> 6 != 0 {
            return err("seul 48 kHz est gere");
        }
        let n = *AC3_WORDS_48K.get((payload[pos + 4] & 0x3F) as usize).ok_or_else(|| ParseError("frmsizecod AC3 invalide".into()))? as usize * 2;
        out.push(&payload[pos..(pos + n).min(payload.len())]);
        pos += n;
    }
    Ok(out)
}

/// Descripteur AC-3 de la PMT (tag 0x81) d'apres l'en-tete de la premiere trame.
pub fn ac3_descriptor(frame: &[u8]) -> PResult<Vec<u8>> {
    if frame.len() < 10 {
        return err("trame AC3 trop courte");
    }
    let (fscod, frmsizecod, bsid) = (frame[4] >> 6, frame[4] & 0x3F, frame[5] >> 3);
    let (bsmod, acmod) = (frame[5] & 7, frame[6] >> 5);
    let word = u32::from_be_bytes(frame[6..10].try_into().unwrap());
    let bit = |p: usize| ((word >> (31 - p)) & 1) as u8;
    let mut pos = 3usize;
    let mut dsurmod = 0u8;
    if acmod & 1 != 0 && acmod != 1 {
        pos += 2;
    }
    if acmod & 4 != 0 {
        pos += 2;
    }
    if acmod == 2 {
        dsurmod = (bit(pos) << 1) | bit(pos + 1);
        pos += 2;
    }
    let lfeon = bit(pos);
    let channels = if acmod != 0 { acmod + if lfeon != 0 { 8 } else { 0 } } else { 0 };
    Ok(vec![0x81, 4, (fscod << 5) | bsid, ((frmsizecod >> 1) << 2) | dsurmod, (bsmod << 5) | (channels << 1), 0])
}

pub fn avc_descriptor(sps_nal: &[u8]) -> Vec<u8> {
    vec![0x28, 4, sps_nal[1], sps_nal[2], sps_nal[3], 0xBF]
}

/// Flux encode, pret a etre multiplexe. `D` : contenu des images et trames en memoire, ou sa place dans un fichier tampon (`Spool`).
#[derive(Debug, Clone)]
pub struct Encoded<D = Vec<u8>> {
    pub video: Vec<VideoAu<D>>,
    /// premiere piste audio
    pub audio: Vec<AudioFrame<D>>,
    /// pistes audio suivantes, dans l'ordre de la PMT
    pub extra_audio: Vec<Vec<AudioFrame<D>>>,
    /// pour chaque piste (la premiere, puis les suivantes) : LPCM (sinon AC-3 ou DTS)
    pub lpcm: Vec<bool>,
    /// pour chaque piste : type de flux Blu-ray (0x81 AC-3, 0x80 LPCM, 0x82 / 0x85 / 0x86 DTS, DTS-HD HR, DTS-HD MA)
    pub codecs: Vec<u8>,
    pub sps: Vec<u8>,
}

impl<D> Encoded<D> {
    /// Nombre de pistes audio.
    pub fn audio_tracks(&self) -> usize {
        if self.audio.is_empty() && self.extra_audio.is_empty() { 0 } else { 1 + self.extra_audio.len() }
    }
}

/// Lit un MPEG-TS (paquets de 188 octets) produit par ffmpeg : unites d'acces video, trames AC3, SPS ; horodatages decales pour
/// commencer a `START_PTS`. Tout est garde en memoire (petits flux) ; voir `load_file` pour un film.
pub fn load_encoded(ts: &[u8]) -> Result<Encoded> { load(Source::Ts(ts), &mut Memory) }

/// Comme `load_encoded`, pour un clip .m2ts (paquets source de 192 octets) : permet de remultiplexer un clip, par exemple pour y
/// ajouter des sous-titres sans refaire l'encodage.
pub fn load_encoded_m2ts(m2ts: &[u8]) -> Result<Encoded> { load(Source::M2ts(m2ts), &mut Memory) }

/// Lit un flux sans le garder en memoire : l'audio va dans le fichier tampon `spool` (cree, supprime avec le `Spool` rendu), sauf
/// le TrueHD, relu comme les images dans `src`, qui doit rester en place aussi longtemps.
pub fn load_file(src: Source, spool: &Path) -> Result<(Encoded<Span>, Spool)> {
    let mut store = Spool::create(spool)?;
    store.read_in_place(src)?;
    let enc = load(src, &mut store)?;
    Ok((enc, store))
}

/// Unites TrueHD par trame lue dans un flux de ffmpeg (environ une trame AC-3).
const THD_RUN: usize = 32;

/// Une piste audio en cours de lecture.
struct TrackLoader<D> {
    asm: PesAssembler,
    /// type de flux ; pour le DTS, celui que justifient les extensions rencontrees
    codec: u8,
    frames: Vec<AudioFrame<D>>,
    /// derniere trame : gardee en memoire tant que la suite peut la completer
    last: Option<AudioFrame>,
    /// endroit de son extension dans le flux lu (TrueHD)
    ext_at: Option<Place>,
    thd_rate: u32,
    thd_anchor: Option<(u64, u64)>,
    /// unites TrueHD deja dans la derniere trame, et leurs echantillons
    thd_run: (usize, u64),
}

impl<D: Blob> TrackLoader<D> {
    fn new(pid: u16, typ: u8) -> Self {
        let codec = if crate::dts::TYPES.contains(&typ) { crate::dts::STREAM_DTS } else { typ };
        TrackLoader { asm: PesAssembler::new(pid), codec, frames: Vec::new(), last: None, ext_at: None, thd_rate: 0, thd_anchor: None, thd_run: (0, 0) }
    }

    /// Range la derniere trame.
    fn flush(&mut self, store: &mut impl Store<D>) -> Result<()> {
        let Some(f) = self.last.take() else { return Ok(()) };
        if crate::dts::TYPES.contains(&self.codec) && self.codec != crate::dts::STREAM_DTS_HD_MA && !f.ext.is_empty() {
            self.codec = crate::dts::stream_type([f.ext.as_slice()]);
        }
        let ext = match self.ext_at.take() { Some(at) => store.put_in_place(f.ext, at)?, None => store.put(f.ext)? };
        self.frames.push(AudioFrame { pts: f.pts, data: store.put(f.data)?, ext });
        Ok(())
    }

    fn push(&mut self, store: &mut impl Store<D>, pts: u64, data: Vec<u8>, ext: Vec<u8>) -> Result<()> {
        self.flush(store)?;
        self.last = Some(AudioFrame { pts, data, ext });
        Ok(())
    }

    /// Decoupe un PES en trames.
    fn pes(&mut self, store: &mut impl Store<D>, e: Pes) -> Result<()> {
        let no_pts = || ParseError("PES audio sans PTS".into());
        let is_dts = crate::dts::TYPES.contains(&self.codec);
        // DTS : une trame par PES (ffmpeg) ; dans un clip Blu-ray, l'extension HD est un second PES (extension 0x72)
        if is_dts && crate::dts::pes_extension_id(&e.header) == Some(crate::dts::PES_EXT_HD) {
            if let Some(last) = &mut self.last { last.ext.extend_from_slice(&e.data); }
            return Ok(());
        }
        let pts = e.pts.ok_or_else(no_pts)?;
        if is_dts {
            let (core, ext) = crate::dts::split(&e.data)?;
            // les horodatages d'un MKV sont arrondis a la milliseconde : la trame suit la precedente, sauf vrai trou
            let pts = match &self.last {
                Some(prev) => {
                    let next = prev.pts + crate::dts::Core::parse(&prev.data)?.ticks();
                    if pts.abs_diff(next) * 2 < crate::dts::Core::parse(core)?.ticks() { next } else { pts }
                }
                None => pts,
            };
            return self.push(store, pts, core.to_vec(), ext.to_vec());
        }
        if self.codec == crate::truehd::STREAM_TYPE {
            match crate::dts::pes_extension_id(&e.header) {
                // clip Blu-ray : un PES de coeur AC-3 (0x76) par trame, suivi des unites TrueHD (0x72) qui lui sont jointes
                Some(crate::truehd::PES_EXT_CORE) => {
                    for (k, fr) in ac3_frames(&e.data)?.into_iter().enumerate() {
                        self.push(store, pts + k as u64 * AC3_FRAME_TICKS, fr.to_vec(), Vec::new())?;
                    }
                }
                Some(crate::truehd::PES_EXT_TRUEHD) => match &mut self.last {
                    Some(last) if last.ext.len() + e.data.len() <= crate::truehd::MAX_PES_BYTES => {
                        if last.ext.is_empty() { self.ext_at = Some(Place { pid: e.pid, packet: e.first_packet, skip: 0 }); }
                        last.ext.extend_from_slice(&e.data);
                    }
                    _ => {
                        self.push(store, pts, Vec::new(), e.data)?;
                        self.ext_at = Some(Place { pid: e.pid, packet: e.first_packet, skip: 0 });
                    }
                },
                // flux de ffmpeg : unites TrueHD seules (le coeur AC-3 est encode a part, voir `attach_truehd_cores`) ; elles sont
                // rangees par trames sans coeur de `THD_RUN` unites qui se suivent (il y en a 1200 par seconde), datees d'apres le total d'echantillons depuis le dernier PTS fiable
                _ => {
                    let units = crate::truehd::units(&e.data, &mut self.thd_rate)?;
                    if units.is_empty() { return Ok(()); }
                    let rate = self.thd_rate;
                    let (p0, mut n) = self.thd_anchor.filter(|&(p0, n)| crate::lpcm::pts_after(p0, n, rate).abs_diff(pts) <= 1440).unwrap_or((pts, 0));
                    for u in units {
                        let at = crate::lpcm::pts_after(p0, n, rate);
                        let (count, samples) = self.thd_run;
                        match &mut self.last {
                            Some(l) if count < THD_RUN && crate::lpcm::pts_after(l.pts, samples, rate) == at => {
                                l.ext.extend_from_slice(u.data);
                                self.thd_run = (count + 1, samples + u.samples as u64);
                            }
                            _ => {
                                self.push(store, at, Vec::new(), u.data.to_vec())?;
                                let skip = u.data.as_ptr() as usize - e.data.as_ptr() as usize;
                                self.ext_at = Some(Place { pid: e.pid, packet: e.first_packet, skip });
                                self.thd_run = (1, u.samples as u64);
                            }
                        }
                        n += u.samples as u64;
                    }
                    self.thd_anchor = Some((p0, n));
                }
            }
            return Ok(());
        }
        if self.codec == crate::lpcm::STREAM_TYPE {
            // datees d'apres les echantillons deja passes dans le paquet (a 96 kHz une trame ne fait pas un nombre entier de ticks)
            let mut n = 0u64;
            for (fr, h) in crate::lpcm::frames(&e.data)? {
                self.push(store, crate::lpcm::pts_after(pts, n, h.rate()), fr.to_vec(), Vec::new())?;
                n += h.samples() as u64;
            }
            return Ok(());
        }
        for (k, fr) in ac3_frames(&e.data)?.into_iter().enumerate() {
            self.push(store, pts + k as u64 * AC3_FRAME_TICKS, fr.to_vec(), Vec::new())?;
        }
        Ok(())
    }
}

/// Lit un flux en une passe ; le contenu des images et des trames est range dans `store`.
fn load<D: Blob, S: Store<D>>(src: Source, store: &mut S) -> Result<Encoded<D>> {
    let (_, _, streams) = parse_psi(src)?;
    let vpid = streams.iter().find(|s| s.0 == 0x1B).ok_or_else(|| ParseError("aucun flux H.264".into()))?.1;
    // pistes audio dans l'ordre de la PMT : AC-3 (0x81), LPCM (0x80 ; ffmpeg ecrit les trames `pcm_bluray` en type prive 0x06)
    // DTS recopie (0x82, 0x85, 0x86, 0x8A) ou TrueHD recopie (0x83)
    let mut tracks: Vec<TrackLoader<D>> = streams.iter().filter(|s| matches!(s.0, 0x81 | 0x80 | 0x06 | 0x83) || crate::dts::TYPES.contains(&s.0))
        .map(|s| TrackLoader::new(s.1, if s.0 == 0x06 { 0x80 } else { s.0 })).collect();
    let mut video: Vec<VideoAu<D>> = Vec::new();
    let mut sps: Option<Vec<u8>> = None;
    let mut on_video = |store: &mut S, e: Pes| -> Result<()> {
        if sps.is_none() {
            if let Some(&(_, off, ln)) = nal_units(&e.data).iter().find(|n| n.0 == 7) { sps = Some(e.data[off..off + ln].to_vec()); }
        }
        video.push(VideoAu { pts: e.pts.ok_or_else(|| ParseError("PES video sans PTS".into()))?, dts: e.dts, data: store.put_in_place(e.data, Place { pid: e.pid, packet: e.first_packet, skip: 0 })? });
        Ok(())
    };
    let mut asm = PesAssembler::new(vpid);
    let mut rd = src.packets()?;
    while let Some(p) = rd.next_packet()? {
        if let Some(e) = asm.push(&p)? { on_video(store, e)?; }
        for t in &mut tracks {
            if let Some(e) = t.asm.push(&p)? { t.pes(store, e)?; }
        }
    }
    if let Some(e) = asm.finish()? { on_video(store, e)?; }
    for t in &mut tracks {
        if let Some(e) = t.asm.finish()? { t.pes(store, e)?; }
        t.flush(store)?;
    }
    let codecs: Vec<u8> = tracks.iter().map(|t| t.codec).collect();
    let lpcm: Vec<bool> = codecs.iter().map(|t| *t == 0x80).collect();
    let first = video.iter().map(|v| v.pts).chain(tracks.iter().flat_map(|t| &t.frames).map(|a| a.pts)).min().ok_or_else(|| ParseError("flux vide".into()))? as i64;
    let shift = START_PTS - first;
    let sh = |p: &mut u64| *p = (*p as i64 + shift) as u64;
    for v in &mut video {
        sh(&mut v.pts);
        if let Some(d) = &mut v.dts { sh(d); }
    }
    video.sort_by_key(|a| a.dts.unwrap_or(a.pts));
    let mut tracks: Vec<Vec<AudioFrame<D>>> = tracks.into_iter().map(|t| t.frames).collect();
    for a in tracks.iter_mut().flatten() { sh(&mut a.pts); }
    let audio = if tracks.is_empty() { Vec::new() } else { tracks.remove(0) };
    Ok(Encoded { video, audio, extra_audio: tracks, lpcm, codecs, sps: sps.ok_or_else(|| ParseError("aucun SPS".into()))? })
}

/// Avance du son sur l'image laissee telle quelle (90 kHz) : amorce de codec, une image.
const MAX_LEAD: u64 = 9000;

/// Retire le son qui precede la premiere image (piste avancee par un decalage negatif, ou source dont le son commence avant
/// l'image) : sinon le clip commencerait sans image, et ses chapitres, comptes depuis le debut du clip, seraient faux.
fn trim_early_audio<D>(enc: &mut Encoded<D>) -> Result<()> {
    let Some(image) = enc.video.iter().map(|v| v.pts).min() else { return Ok(()) };
    let mut cut = false;
    for (k, t) in std::iter::once(&mut enc.audio).chain(&mut enc.extra_audio).enumerate() {
        if t.first().map_or(true, |a| a.pts + MAX_LEAD >= image) { continue; }
        // la trame qui couvre la premiere image est gardee
        let n = t.partition_point(|a| a.pts <= image).saturating_sub(1);
        if n + 1 == t.len() { return Err(Error::Format(trf!("audio track {}: with this offset, nothing is left of the track", k + 1))); }
        t.drain(..n);
        cut = true;
    }
    if cut {
        let first = std::iter::once(&enc.audio).chain(&enc.extra_audio).flatten().map(|a| a.pts).chain([image]).min().unwrap_or(image);
        let back = first.saturating_sub(START_PTS as u64);
        for v in &mut enc.video {
            v.pts -= back;
            if let Some(d) = &mut v.dts { *d = d.saturating_sub(back); }
        }
        for a in std::iter::once(&mut enc.audio).chain(&mut enc.extra_audio).flatten() { a.pts -= back; }
    }
    Ok(())
}

/// Entrelace une piste TrueHD lue dans le TS de ffmpeg (`thd` : une unite d'acces par trame, sans coeur) avec son coeur AC-3
/// encode a part (`core`) : les unites sont jointes a la trame AC-3 qui les porte (la derniere qui commence avant elles), en paquets de
/// `truehd::MAX_PES_BYTES` octets au plus.
fn interleave_truehd<D: Blob, S: Store<D>>(store: &mut S, core: Vec<AudioFrame<D>>, thd: Vec<AudioFrame<D>>) -> Result<Vec<AudioFrame<D>>> {
    if core.is_empty() || thd.is_empty() { return Err(ParseError("piste TrueHD ou coeur AC-3 vide".into()).into()); }
    let (mut out, mut cursor, mut rate) = (Vec::with_capacity(core.len()), Cursor::default(), 0);
    let mut cores = core.into_iter().peekable();
    // trame en cours : instant, coeur, unites deja jointes
    let Some(first) = cores.next() else { return Ok(out) };
    let (mut pts, mut data, mut ext) = (first.pts, first.data, Vec::new());
    // ses unites se suivent dans le flux lu, a partir d'un octet d'une des trames de `thd` : inutile de les recopier
    let mut from: (&D, usize) = (&thd[0].ext, 0);
    for run in &thd {
        let bytes = store.get(&run.ext, &mut cursor)?.to_vec();
        let mut n = 0u64;
        for u in crate::truehd::units(&bytes, &mut rate)? {
            let at = crate::lpcm::pts_after(run.pts, n, rate);
            n += u.samples as u64;
            // trame suivante des que l'unite y commence, a une demi-unite pres (40 echantillons a 48 kHz = 833 ticks)
            while let Some(c) = cores.next_if(|c| c.pts <= at + 417) {
                out.push(AudioFrame { pts, data, ext: store.put_from(std::mem::take(&mut ext), from.0, from.1)? });
                (pts, data) = (c.pts, c.data);
            }
            if !ext.is_empty() && ext.len() + u.data.len() > crate::truehd::MAX_PES_BYTES {
                out.push(AudioFrame { pts, data: std::mem::take(&mut data), ext: store.put_from(std::mem::take(&mut ext), from.0, from.1)? });
                pts = at;
            }
            if ext.is_empty() { from = (&run.ext, u.data.as_ptr() as usize - bytes.as_ptr() as usize); }
            ext.extend_from_slice(u.data);
        }
    }
    out.push(AudioFrame { pts, data, ext: store.put_from(ext, from.0, from.1)? });
    for c in cores { out.push(AudioFrame { pts: c.pts, data: c.data, ext: D::default() }); }
    Ok(out)
}

/// Apres `load_encoded` d'un TS dont les pistes sont celles de la video (`is_truehd[k]` : la piste k est du TrueHD recopie) suivies
/// d'un coeur AC-3 par piste TrueHD, dans l'ordre : joint chaque coeur a sa piste et le retire de la liste.
pub fn attach_truehd_cores(enc: &mut Encoded, is_truehd: &[bool]) -> Result<()> { attach_cores(&mut Memory, enc, is_truehd) }

fn attach_cores<D: Blob, S: Store<D>>(store: &mut S, enc: &mut Encoded<D>, is_truehd: &[bool]) -> Result<()> {
    let (n, m) = (is_truehd.len(), is_truehd.iter().filter(|b| **b).count());
    if m == 0 { return Ok(()); }
    let mut all: Vec<Vec<AudioFrame<D>>> = std::iter::once(std::mem::take(&mut enc.audio)).chain(std::mem::take(&mut enc.extra_audio)).collect();
    if all.len() != n + m { return Err(Error::Format(format!("{} pistes audio lues, {} attendues (TrueHD et coeurs AC-3)", all.len(), n + m))); }
    let mut cores = all.split_off(n).into_iter();
    for (k, is) in is_truehd.iter().enumerate() {
        if *is {
            let core = cores.next().unwrap_or_default();
            all[k] = interleave_truehd(store, core, std::mem::take(&mut all[k]))?;
            enc.codecs[k] = crate::truehd::STREAM_TYPE;
        }
    }
    enc.codecs.truncate(n);
    enc.lpcm.truncate(n);
    enc.audio = all.remove(0);
    enc.extra_audio = all;
    Ok(())
}

/// Pistes a donner a ffmpeg : celles de la video, puis un coeur AC-3 (640 kb/s en 5.1, 448 en stereo ; meme source, meme decalage) pour
/// chaque piste TrueHD recopiee. Retourne aussi, par piste de la video, si elle est du TrueHD recopie.
fn with_truehd_cores(tools: &Tools, src: &Path, tracks: &[crate::audio::AudioTrackCfg]) -> (Vec<crate::audio::AudioTrackCfg>, Vec<bool>) {
    use crate::audio::{AudioFormat, AudioSource};
    let flags: Vec<bool> = tracks.iter().map(|t| t.format == AudioFormat::TruehdCopy).collect();
    let mut all = tracks.to_vec();
    for t in tracks.iter().filter(|t| t.format == AudioFormat::TruehdCopy) {
        let (path, index) = match &t.source {
            AudioSource::Embedded(n) => (src.to_path_buf(), *n),
            AudioSource::File(f) => (PathBuf::from(f), 0),
        };
        let channels = ffmpeg::list_audio_streams(tools, &path).ok().and_then(|l| l.into_iter().find(|s| s.index == index)).map_or(6, |s| s.channels);
        let mut c = t.clone();
        c.gain_db = 0.0;
        c.normalize = Some(false);
        c.sample_rate = 0;
        c.lpcm_channels = crate::audio::LpcmChannels::Source;
        (c.format, c.bitrate) = if channels > 2 { (AudioFormat::Ac3Surround, crate::audio::AC3_MAX_KBPS) } else { (AudioFormat::Ac3, 448) };
        all.push(c);
    }
    (all, flags)
}

/// Muxage M2TS d'un flux encode (`lang` : code de langue de la piste audio, 3 lettres).
pub fn mux_encoded(enc: &Encoded, lang: [u8; 3]) -> Result<(Vec<u8>, MuxStats)> {
    mux_encoded_subs(enc, lang, &[])
}

/// Piste de sous-titres PGS prete a etre multiplexee.
#[derive(Debug, Clone)]
pub struct PgOut {
    pub lang: [u8; 3],
    pub specs: Vec<PesSpec>,
}

/// Une piste a produire : repliques (temps en ms depuis le debut de la video), langue et style.
#[derive(Debug, Clone)]
pub struct SubSpec {
    pub lang: [u8; 3],
    pub cues: Vec<crate::subtitle::Cue>,
    pub style: crate::subtitle::SubStyle,
}

/// Nombre maximal de pistes de sous-titres par video.
pub const MAX_SUB_TRACKS: usize = 8;

/// Duree de l'image d'un flux encode, en millisecondes (derniere image comprise).
pub fn video_ms<D>(enc: &Encoded<D>) -> Result<i64> {
    let pts: Vec<u64> = enc.video.iter().map(|v| v.pts).collect();
    let fps = crate::tsclip::frame_rate(&pts).map_err(|e| Error::Format(e.0))?;
    let (a, b) = (pts.iter().min().copied().unwrap_or(0), pts.iter().max().copied().unwrap_or(0));
    Ok(((b - a) as f64 / 90.0 + 1000.0 / fps).round() as i64)
}

/// Rend et encode les pistes de sous-titres d'un flux encode. Le temps 0 des repliques est la premiere image de la video.
pub fn encode_sub_tracks<D>(enc: &Encoded<D>, specs: &[SubSpec], renderer: &dyn crate::project::Renderer) -> Result<Vec<PgOut>> {
    if specs.len() > MAX_SUB_TRACKS {
        return Err(Error::Format(format!("{MAX_SUB_TRACKS} pistes de sous-titres au plus par video")));
    }
    let (w, h, _) = crate::tsclip::parse_sps(&enc.sps).map_err(|e| Error::Format(e.0))?;
    let pts: Vec<u64> = enc.video.iter().map(|v| v.pts).collect();
    let fps = crate::tsclip::frame_rate(&pts).map_err(|e| Error::Format(e.0))?;
    let rate_code = crate::tsclip::FRAME_RATES.iter().find(|r| r.0 == fps).map(|r| r.2).ok_or_else(|| Error::Format(format!("cadence {fps} non geree")))?;
    let base = pts.iter().copied().min().ok_or_else(|| Error::Format("aucune image video".into()))?;
    let end = video_ms(enc)?;
    let mut out = Vec::new();
    for sp in specs {
        // une replique apres la derniere image ne serait jamais affichee, et allongerait le clip
        let cues = crate::subtitle::merge(&crate::subtitle::until(&sp.cues, end));
        let t = crate::pgs::encode_track(&cues, &sp.style, renderer, (w, h), rate_code, base, START_PTS as u64).map_err(Error::Format)?;
        out.push(PgOut { lang: sp.lang, specs: t });
    }
    Ok(out)
}

/// Piste de sous-titres vide (n'affiche rien) pour un flux encode.
pub fn empty_sub_track<D>(enc: &Encoded<D>, lang: [u8; 3]) -> Result<PgOut> {
    let (w, h, _) = crate::tsclip::parse_sps(&enc.sps).map_err(|e| Error::Format(e.0))?;
    let pts: Vec<u64> = enc.video.iter().map(|v| v.pts).collect();
    let fps = crate::tsclip::frame_rate(&pts).map_err(|e| Error::Format(e.0))?;
    let rate_code = crate::tsclip::FRAME_RATES.iter().find(|r| r.0 == fps).map(|r| r.2).ok_or_else(|| Error::Format(format!("cadence {fps} non geree")))?;
    Ok(PgOut { lang, specs: crate::pgs::empty_track((w, h), rate_code, START_PTS as u64) })
}

/// Muxage avec des pistes de sous-titres PGS (PID 0x1200 + n).
pub fn mux_encoded_subs(enc: &Encoded, lang: [u8; 3], subs: &[PgOut]) -> Result<(Vec<u8>, MuxStats)> {
    mux_encoded_tracks(enc, &[lang], subs)
}

/// Comme `mux_encoded_subs`, avec une langue par piste audio (`audio_langs[k]` pour la piste k ; la derniere sert aux pistes suivantes).
/// PID audio : 0x1100 + numero de piste.
pub fn mux_encoded_tracks(enc: &Encoded, audio_langs: &[[u8; 3]], subs: &[PgOut]) -> Result<(Vec<u8>, MuxStats)> {
    let mut buf = Vec::new();
    let stats = mux_to(&Memory, enc, audio_langs, subs, &mut buf)?;
    Ok((buf, stats))
}

/// Multiplexe dans le fichier `out` (retire en cas d'echec), sans garder le clip en memoire.
pub fn mux_file<D: Blob, S: Store<D>>(store: &S, enc: &Encoded<D>, audio_langs: &[[u8; 3]], subs: &[PgOut], out: &Path) -> Result<MuxStats> {
    let write = || -> Result<MuxStats> {
        let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(out)?);
        let stats = mux_to(store, enc, audio_langs, subs, &mut w)?;
        std::io::Write::flush(&mut w)?;
        Ok(stats)
    };
    write().inspect_err(|_| { let _ = std::fs::remove_file(out); })
}

fn mux_to<D: Blob, S: Store<D>>(store: &S, enc: &Encoded<D>, audio_langs: &[[u8; 3]], subs: &[PgOut], out: &mut dyn std::io::Write) -> Result<MuxStats> {
    let mut streams = vec![PmtStream { stream_type: 0x1B, pid: 0x1011, desc: avc_descriptor(&enc.sps) }];
    let all: Vec<&Vec<AudioFrame<D>>> = if enc.audio_tracks() == 0 { vec![] } else { std::iter::once(&enc.audio).chain(enc.extra_audio.iter()).collect() };
    let mut audios: Vec<(u16, &[AudioFrame<D>])> = Vec::new();
    let mut cursor = Cursor::default();
    for (k, tr) in all.iter().enumerate() {
        let Some(a0) = tr.first() else { return Err(Error::Format(format!("piste audio {} vide", k + 1))) };
        let head = store.get(&a0.data, &mut cursor)?;
        let lang = audio_langs.get(k).or(audio_langs.last()).copied().unwrap_or(*b"und");
        let pid = 0x1100 + k as u16;
        let lpcm = enc.lpcm.get(k).copied().unwrap_or(false);
        let codec = enc.codecs.get(k).copied().unwrap_or(if lpcm { crate::lpcm::STREAM_TYPE } else { 0x81 });
        let mut d = if crate::dts::TYPES.contains(&codec) {
            crate::dts::registration_descriptor(codec, head)?
        } else if codec == crate::truehd::STREAM_TYPE {
            crate::truehd::registration_descriptor(head)?
        } else if lpcm {
            crate::lpcm::registration_descriptor(head)?
        } else {
            let mut d = vec![0x05, 0x04, 0x41, 0x43, 0x2d, 0x33];
            d.extend(ac3_descriptor(head)?);
            d
        };
        d.extend_from_slice(&[0x0A, 4]);
        d.extend_from_slice(&lang);
        d.push(0);
        streams.push(PmtStream { stream_type: codec, pid, desc: d });
        audios.push((pid, tr.as_slice()));
    }
    let mut tracks = Vec::new();
    for (k, t) in subs.iter().enumerate() {
        let pid = crate::pgs::PG_PID0 + k as u16;
        let mut d = vec![0x0A, 4];
        d.extend_from_slice(&t.lang);
        d.push(0);
        streams.push(PmtStream { stream_type: crate::pgs::PG_STREAM_TYPE, pid, desc: d });
        tracks.push(SubTrack { pid, specs: t.specs.clone() });
    }
    crate::vmux::mux_streams(store, &enc.video, &audios, &tracks, &streams, &MuxParams::default(), out)
}

#[derive(Debug, Clone)]
pub struct FilmStats {
    pub cible: String,
    pub images: usize,
    pub trames_audio: usize,
    pub mux: MuxStats,
}

/// Video quelconque -> contenu d'un .m2ts Blu-ray.
pub fn make_film_m2ts(
    tools: &Tools, src: &Path, lang: [u8; 3], opts: &EncodeOpts, workdir: Option<&Path>, progress: &mut dyn FnMut(f64), cancel: &AtomicBool,
) -> Result<(Vec<u8>, FilmStats)> {
    make_film_m2ts_tracks(tools, src, &[lang], &[], opts, workdir, progress, cancel)
}

/// Comme `make_film_m2ts`, avec des pistes audio choisies (`tracks`, chemins des fichiers audio utilisables tels quels) et la langue
/// de chacune (`langs`, voir `mux_encoded_tracks`). `tracks` vide : la premiere piste audio du fichier.
#[allow(clippy::too_many_arguments)]
pub fn make_film_m2ts_tracks(
    tools: &Tools, src: &Path, langs: &[[u8; 3]], tracks: &[crate::audio::AudioTrackCfg], opts: &EncodeOpts, workdir: Option<&Path>,
    progress: &mut dyn FnMut(f64), cancel: &AtomicBool,
) -> Result<(Vec<u8>, FilmStats)> {
    in_memory(workdir, |out| make_film_file(tools, src, langs, tracks, opts, workdir, progress, cancel, out))
}

/// Contenu d'un clip que `make` ecrit dans un fichier (petits clips, essais).
fn in_memory(workdir: Option<&Path>, make: impl FnOnce(&Path) -> Result<FilmStats>) -> Result<(Vec<u8>, FilmStats)> {
    let tmp = TempDir::new(workdir)?;
    let out = tmp.0.join("clip.m2ts");
    let stats = make(&out)?;
    Ok((std::fs::read(&out)?, stats))
}

/// Lit le TS de ffmpeg `ts`, avec un fichier tampon a cote (a lacher avant de supprimer le dossier).
fn open_ts(ts: &Path) -> Result<(Encoded<Span>, Spool)> { load_file(Source::TsFile(ts), &ts.with_extension("tampon")) }

/// Comme `make_film_m2ts_tracks`, mais ecrit le clip dans le fichier `out` : la memoire utilisee ne depend pas de la taille du film
/// (seuls les horodatages et la place des images et trames y sont gardes).
#[allow(clippy::too_many_arguments)]
pub fn make_film_file(
    tools: &Tools, src: &Path, langs: &[[u8; 3]], tracks: &[crate::audio::AudioTrackCfg], opts: &EncodeOpts, workdir: Option<&Path>,
    progress: &mut dyn FnMut(f64), cancel: &AtomicBool, out: &Path,
) -> Result<FilmStats> {
    let info = ffmpeg::probe(tools, src)?;
    let tmp = TempDir::new(workdir)?;
    let ts_path = tmp.0.join("enc.ts");
    let (ff_tracks, thd) = with_truehd_cores(tools, src, tracks);
    let target = ffmpeg::encode_to_ts_tracks(tools, src, &ts_path, &info, opts, &ff_tracks, progress, cancel)?;
    let (mut enc, mut store) = open_ts(&ts_path)?;
    trim_early_audio(&mut enc)?;
    attach_cores(&mut store, &mut enc, &thd)?;
    // encodeur materiel : son flux est verifie (un pilote peut ignorer un reglage sans le dire)
    let hw = opts.uses_hw(target.scan);
    if hw {
        let r = crate::h264check::check_in(&store, &enc.video, opts.keyint)?;
        if !r.ok() { return Err(Error::NotCompliant(r.issues.join("; "))); }
    }
    if !tracks.is_empty() && enc.audio_tracks() != tracks.len() {
        return Err(Error::Format(format!("{} pistes audio demandees, {} produites par l'encodage", tracks.len(), enc.audio_tracks())));
    }
    let mux = mux_file(&store, &enc, langs, &[], out)?;
    let frames = enc.audio.len() + enc.extra_audio.iter().map(Vec::len).sum::<usize>();
    let cible = if opts.copy_video {
        format!("{} ({})", target.label, crate::i18n::tr("video stream copied"))
    } else if hw {
        format!("{} ({})", target.label, crate::i18n::tr(opts.encoder.label()))
    } else {
        target.label.to_string()
    };
    Ok(FilmStats { cible, images: enc.video.len(), trames_audio: frames, mux })
}

/// Image fixe -> clip video seul (pas d'audio) de `seconds` secondes au format `size`.
pub fn make_still_m2ts(
    tools: &Tools, image: &Path, seconds: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, workdir: Option<&Path>, cancel: &AtomicBool,
) -> Result<(Vec<u8>, FilmStats)> {
    in_memory(workdir, |out| make_still_file(tools, image, seconds, size, fps, opts, workdir, cancel, out))
}

/// Comme `make_still_m2ts`, dans le fichier `out`.
#[allow(clippy::too_many_arguments)]
pub fn make_still_file(
    tools: &Tools, image: &Path, seconds: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, workdir: Option<&Path>, cancel: &AtomicBool, out: &Path,
) -> Result<FilmStats> {
    let tmp = TempDir::new(workdir)?;
    let ts_path = tmp.0.join("still.ts");
    ffmpeg::make_still_ts(tools, image, &ts_path, seconds, size, fps, opts, cancel)?;
    let (enc, store) = open_ts(&ts_path)?;
    let mux = mux_file(&store, &enc, &[*b"und"], &[], out)?;
    Ok(FilmStats { cible: format!("{}x{} fixe", size.0, size.1), images: enc.video.len(), trames_audio: 0, mux })
}

/// Fond de menu anime ou sonore -> fichier .m2ts `out` (video, et audio si le fond a du son). Voir `ffmpeg::make_menu_bg_ts`.
#[allow(clippy::too_many_arguments)]
pub fn make_menu_bg_file(
    tools: &Tools, visual: ffmpeg::BgVisual, layer: Option<&Path>, music: Option<&Path>, seconds: f64, size: (u32, u32), fps: &str, lang: [u8; 3],
    opts: &EncodeOpts, workdir: Option<&Path>, cancel: &AtomicBool, out: &Path,
) -> Result<FilmStats> {
    let tmp = TempDir::new(workdir)?;
    let ts_path = tmp.0.join("fond.ts");
    ffmpeg::make_menu_bg_ts(tools, visual, layer, music, &ts_path, seconds, size, fps, opts, cancel)?;
    let (enc, store) = open_ts(&ts_path)?;
    let mux = mux_file(&store, &enc, &[lang], &[], out)?;
    Ok(FilmStats { cible: format!("{}x{} fond de menu", size.0, size.1), images: enc.video.len(), trames_audio: enc.audio.len(), mux })
}

#[cfg(test)]
mod truehd_tests {
    use super::*;

    /// Unites de 10 octets a 48 kHz (75 ticks), la premiere avec la synchro principale ; l'octet 9 porte leur numero.
    fn run(pts: u64, numbers: std::ops::Range<u8>, sync: bool) -> AudioFrame {
        let mut ext = Vec::new();
        for (k, n) in numbers.enumerate() {
            let s = sync && k == 0;
            ext.extend([0, 5, 0, 0]);
            ext.extend(if s { [0xF8, 0x72, 0x6F, 0xBA, 0] } else { [0; 5] });
            ext.push(n);
        }
        AudioFrame { pts, data: Vec::new(), ext }
    }

    #[test]
    fn units_go_to_the_core_frame_that_carries_them() {
        let core = |pts: u64| AudioFrame { pts, data: vec![pts as u8], ext: Vec::new() };
        // 1000 et 1075 precedent la premiere trame ; 3465 est a moins de 417 ticks de 3880 ; la trame 6760 n'a rien
        let thd = vec![run(1000, 0..2, true), run(3390, 2..4, false), run(3540, 4..5, false), run(9700, 5..6, false)];
        let out = interleave_truehd(&mut Memory, [2000, 3880, 6760, 9640, 12520].map(core).to_vec(), thd).unwrap();
        let got: Vec<(u64, Vec<u8>)> = out.iter().map(|f| (f.pts, f.ext.chunks(10).map(|u| u[9]).collect())).collect();
        assert_eq!(got, vec![(2000, vec![0, 1, 2]), (3880, vec![3, 4]), (6760, vec![]), (9640, vec![5]), (12520, vec![])]);
        assert!(out.iter().all(|f| f.data == [f.pts as u8]));
    }
}
